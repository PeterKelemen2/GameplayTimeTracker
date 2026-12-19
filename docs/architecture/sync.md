# Desktop ↔ cloud sync

## Principles

1. **The desktop is the source of truth** for its own games, sessions and snapshots. The cloud holds a copy, plus the
   user-level data that no single device owns: the canonical game mapping, the profile picture, and privacy settings.
2. **Offline first.** Every change that needs to reach the cloud is written to the local `sync_outbox` table in the
   same transaction as the change itself. A sync worker drains the outbox when the account is reachable. Losing
   network never blocks tracking or backups.
3. **Idempotent and retry-safe.** Every push carries a client-made ID: `local_session_id`, `client_snapshot_id` or
   `local_game_id`. The server stores each one once per `(device_id, client_id)`, so the desktop can retry any request
   blindly. A session is never edited: a retry gets `duplicate` ([ADR 0047]).
4. **No server-to-desktop push in v1.** The desktop polls. It syncs on startup, after outbox writes (debounced
   5 s), and every 10 minutes. Presence is the only near-real-time channel, and it only goes up from the desktop.

## Connecting

The details are in [ADR 0044]. The UI connects to one server in M6; the schema and the outbox stay keyed by
`cloud_account_id`, so a later version can allow more. Only one `cloud_accounts` row may exist: connecting to another
server needs **Forget server** first (`cloud.account_exists`).

1. The user types the server address in Settings → Cloud. The page sends the text once, with the device name, to `cloud_connect_begin(url, device_name)`.
   Rust normalizes it:
   - Trim; at most 2048 characters.
   - If the user typed no scheme, the desktop uses `https://`. It never falls back to `http://` on its own, because an
     attacker on the network could make the HTTPS attempt fail on purpose. Only `http` and `https` are allowed.
   - A URL with user info (`user:pass@host`) is rejected (`cloud.url_invalid`), and so is a query or a fragment.
   - **No base path.** A path other than `/` is refused: the server serves from the root.
   - The host is lower-cased (IDNA), the default port is left out, and the address has no trailing slash.
2. The desktop calls `<url>/api/v1/server-info` (10 s timeout, 64 KiB cap, no redirects). It supports exactly
   `api_version == 1`; lower is "server too old", higher "server too new". Its own version must be at least
   `min_desktop_version`. `setup_required` means that the server has no admin yet.
3. **Native confirmation.** Rust shows a native dialog that names the server's origin. For `http` it carries the
   plain-HTTP warning ([ADR 0003]); confirming it records `plain_http_acknowledged`. Only then does Rust build the
   authorize address from the normalized URL and open it in the browser, from Rust. The page never sends the authorize
   address ([ADR 0044] amends [ADR 0033]).
4. PKCE pairing runs ([cloud.md § Desktop pairing](cloud.md#desktop-pairing-oauth-20-authorization-code-with-pkce)).
5. The desktop stores the `cloud_accounts` row and keeps the refresh token in the OS credential store, under
   `cloud_refresh.<cloud_account_id>` (the Linux fallback file rules of the SGDB key apply). The access token stays in
   memory. No token crosses IPC.
6. The first sync starts: game mapping for every game that is not deleted, then the history backfill
   ([§ Sessions](#sessions)). Snapshots follow in M7.

- **Change address** needs an `https` address (`cloud.https_required`). The same address as the stored one does
  nothing: the outcome is `declined`, with no dialog. The server-info check runs first, without a token. A pairing for another remote
  user does not replace the account: the outcome is `other_user`, as in a new connect, and the desktop then asks to
  replace it.
- **The scheme is pinned to the account.** If an account was paired over HTTPS, the desktop refuses to talk to it over
  HTTP later (`cloud.scheme_downgrade`). Moving a server from HTTP to HTTPS, or to another host name, uses **Change
  address**, which is a new pairing with the new `https` address: a native dialog names the old and the new origin,
  the user signs in again in the browser, and the token request sends `previous_device_id`. The stored address
  changes only after the exchange succeeds, and no token is ever sent to the new address before that ([ADR 0044]).
- **Pairing again.** A new pairing after `needs_reauth` uses the stored URL, and skips the dialog only when the scheme
  and origin are unchanged. A new pairing sends `previous_device_id`, so the server moves the old device's mappings,
  sessions and offsets to the new device (device succession, [ADR 0043]). Without it, the next backfill would store
  every session again, because idempotency keys are per device.

**Disconnect** revokes the device on the server (`DELETE /api/v1/devices/me`, best effort), deletes the local token
and sets `status = disconnected`. The mappings and the outbox stay. While disconnected, nothing new is written to the
outbox except tombstones ([§ Sessions](#sessions)). Connecting again to the same server keeps the mappings. If the
new pairing is for a different remote user, the desktop first deletes the old account row, with its mappings and its
outbox, after a native confirmation that names the number of waiting changes.

**Forget server** (only while disconnected or `needs_reauth`) deletes the account row with its mappings and its
outbox, after a native confirmation that names the server and the number of waiting changes. Synced data stays on the server until the user deletes it there.

## Game mapping

The server must know which `user_game` each local game belongs to before it accepts sessions or snapshots for that
game ([ADR 0045]).

```
for the games with a game.resolve entry in the outbox, up to 200 per call:
  POST /api/v1/devices/me/games:resolve
       [{ local_game_id, name, sgdb_id?, imported?: { legacy_key, seconds } }, …]

  server, for each game, in the same order:
    if this device has a mapping for it, and no sgdb_id or the same catalog game:
        → mapped (idempotent)
    if sgdb_id is present:
        find or create the catalog game for (sgdb, sgdb_id)
            (checked through the SGDB proxy when the server has a key;
             an ID that SGDB does not know → rejected games.sgdb_unknown)
        find or create the user_game for (user, that game)
        create or replace the mapping
        → mapped automatically
    else:
        return up to 10 candidates: the user's existing user_games
        (identified and unidentified), ranked by name similarity
        → needs_decision
```

The desktop sends no process names: the server stores none, so it could not compare them. The answer for each game is
`mapped { user_game }`, `needs_decision { candidates }` or `rejected { code }`.

The server does not search SGDB during this call. The desktop asks for SGDB results (`/sgdb/search`) only when the user
opens the Identify game dialog for a game. A first sync with hundreds of unidentified games then takes a few requests,
instead of hundreds of round trips and hundreds of SGDB searches against the shared key.

The user decides in the **Identify game** dialog. It never opens on its own: it opens from the list "Games that need
identifying" in Settings → Cloud, or from the game page ("Cloud: not identified", or **Change…**). The decision goes
to `POST /api/v1/devices/me/games/{local_game_id}:map` with exactly one of `{ user_game_id }`, `{ sgdb_id }` or
`{ unidentified: true }`, plus `name` and `imported?`:

| User choice                             | Effect                                                                                                    |
|-----------------------------------------|-----------------------------------------------------------------------------------------------------------|
| An existing identified `user_game`      | Map to it. The desktop copies `sgdb_id` to the local game, so shared stats start working.                |
| An existing unidentified `user_game`    | Map to it. The game stays unidentified.                                                                   |
| An SGDB search result                   | Create or reuse a catalog game and a `user_game`, then map to it. The local `sgdb_id` is set.             |
| "Keep as unidentified"                  | Create a new `user_game` with `game_id = NULL`. It syncs and backs up, but does not appear in shared stats. |

SGDB search in the dialog goes through the cloud proxy when `server-info.sgdb_proxy` is `true`, else through the
user's own key; without either, a note says that search is off. A local `sgdb_id` that another game already has is
refused with `game.conflict`, and the dialog names that game.

The dialog says plainly, before any pick, that an unidentified or wrongly identified game can attach to the wrong
shared stats or save history. Users can re-identify a game later from either side.

- **Re-identifying.** Replacing a mapping, through `:map` or a resolve with a new `sgdb_id`, moves this device's
  sessions and imported offsets of the old `user_game` to the new one, in one transaction. Other devices keep their
  own mappings.
- **When the desktop resolves** (the outbox entry `game.resolve`): on connect, for every game that is not deleted;
  when a game is created; when the local `sgdb_id` of a mapped game changes (the server then remaps); and when a
  deleted game is restored. Local renames do not reach the server in M6.
- **Soft-deleted games** are not resolved. Their sessions wait in the outbox until the game is restored, or go with a
  purge ([desktop.md § Deleted games](desktop.md#deleted-games)).

**Adding a game while connected.** If the user has `user_games` with snapshots on the server, the add-game flow asks:
"Restore saves from an existing game?" The list shows the user's existing `user_games`, identified or not, with their
latest snapshot dates. Picking one maps the new local game to it (copying its `sgdb_id` if it has one) and offers to
restore the latest snapshot into the save path once the user sets one.

## Sessions

The details are in [ADR 0047].

- When a session ends (a normal end, or crash recovery), or the user adds a manual session, its row goes into the
  outbox in the same transaction. Running sessions do not; presence covers them. The payload is read from the
  database at send time, so a session deleted in the meantime is not sent.
- Session rows go into the outbox only while the account is `active` or `needs_reauth` and `session_sync` is `on`.
  Turning `session_sync` off (the backfill choice **None**, or the toggle) deletes the `session.upsert` rows that wait.
  Tombstones stay.
- **Imports.** An import of v2 data or of a data file writes `game.resolve` for each game it creates, and no
  `session.upsert`: **Upload all history** covers the imported sessions. A replace import that drops sessions writes
  their tombstones in the same transaction.
- **Push:** `POST /api/v1/sessions:batch` with up to 500 sessions, only of games that are mapped and not deleted. The
  worker runs the time checks below locally first: a session that fails one is a rejection without a request.
  `{ local_session_id, local_game_id, started_at, ended_at, source, visibility }`. Times are RFC 3339 UTC strings with
  milliseconds (`2026-12-18T10:00:00.000Z`), as in every protocol type. The server resolves `local_game_id` through
  `device_game_mappings`. The body limit of this route is 256 KiB.
- **The answer** has one entry per session:

  | Answer             | Meaning                                  | The desktop                                           |
  |--------------------|------------------------------------------|-------------------------------------------------------|
  | `stored`           | Stored now                               | Deletes the outbox row                                |
  | `duplicate`        | Stored earlier (a retry, or the same imported session from another PC) | Deletes the outbox row  |
  | `rejected { code }` | A server check failed; permanent        | Deletes the row, records it in `sync_rejection`, logs it |
  | `not_mapped`       | The game has no mapping on the server    | Keeps the row, clears the local mapping, resolves the game again |

- A session whose game has no mapping yet, or whose game is deleted, waits in the outbox, due and without an attempt,
  until the game is mapped or restored.
- **Server-side checks.** The server rejects a session when:
  - `ended_at` is not after `started_at` (`sessions.invalid_range`)
  - `ended_at` is more than 5 minutes in the future (`sessions.in_future`)
  - `started_at` is before 2000-01-01 (`sessions.too_old`)
  - the session is longer than 7 days (`sessions.too_long`)
  - `source` or `visibility` has an unknown value (`validation.invalid_body`)

  An imported offset must be between 0 and 360 000 000 seconds (100 000 h; `games.offset_out_of_range`). The batch
  response reports each rejected row as a permanent failure, so the desktop removes it from the outbox and does not
  retry it forever. The checks are the same for every `source`. They catch bugs and corrupt data. They do not try to
  catch users who lie about their playtime ([ADR 0010]).
- **Imported sessions dedupe per user.** A session with `source = 'imported'` has an ID derived from the v2 data
  ([legacy-import.md § Stable IDs](../legacy-import.md#stable-ids)). The server stores it only if this user has no
  imported session with the same `local_session_id` yet, on any device. Re-sending it from a second PC succeeds, but
  stores nothing.
- The server decides each session's effective visibility
  ([cloud.md § Presence](cloud.md#presence-and-public-stats)). In M6 a session is `public` only when the desktop sent
  `public`, the user's `default_visibility` is `public`, and `private_mode_until` is `NULL` or past. M8 adds
  `private_mode_periods` and the full rule.
- **Backfill.** On first connect, the desktop asks whether to upload history:
  - **All sessions:** every ended session of the games that are not deleted goes into the outbox, in chunks.
  - **From now on:** nothing now.
  - **None:** `session_sync` becomes `off`, and no session goes into the outbox.

  Settings → Cloud can turn session sync on or off later, and run **Upload all history**.
- **Deletes.** A session deleted locally sends a tombstone. The outbox gets `session.delete`, and a pending
  `session.upsert` of the same session is removed. The tombstone is written whenever an account row exists, in any
  status and with either `session_sync` value: an earlier upsert may have reached the server. The worker sends them
  with `POST /api/v1/sessions:delete`, at most 500 `local_session_id`s per call. The server deletes only the sessions
  of the calling device, ignores unknown IDs, and answers `{ deleted }`. An imported session that another device
  stored first is not deleted. Purging a game sends the tombstones of all its sessions.
- **Legacy offsets.** `game.imported_seconds` and `game.legacy_key` are sent with the game-mapping request (resolve or
  `:map`). The server stores them in `imported_offsets`, keyed by `(user_id, legacy_key)`, only once the game is
  mapped. If the key already exists for this user, the server keeps the first row. The offset belongs to the
  `user_game` that its first device mapped it to, and follows that device's mapping if the game is re-identified
  later. The offset never becomes a session.
- **Totals.** The total for a `user_game` is its sessions, with overlapping time counted once, plus its imported
  offsets ([cloud.md § Rankings](cloud.md#rankings)).

### The sync worker

One task in `desktop-core` drains the outbox. It runs when the core starts, after an outbox write, every 10 minutes,
when a row's backoff or the worker's own backoff ends, and on **Sync now**. The debounce does not reset: the writes
within 5 s of the first one make one run. One run at a time; **Sync now** also runs after a pause and ignores the
worker's backoff.

```mermaid
flowchart TD
  start[Run starts] --> ver{"server-info: versions match?"}
  ver -- no --> pause["Pause, emit cloud-sync-changed, touch no data"]
  ver -- yes --> tok{"Access token missing or expires within 60 s?"}
  tok -- yes --> refresh[Refresh, one at a time]
  tok -- no --> resolve
  refresh -- ok --> resolve["game.resolve rows, 200 per call"]
  refresh -- 401 --> reauth["needs_reauth: delete the token, stop, show Re-pair"]
  resolve --> tomb["Tombstones, 500 per call"]
  tomb --> up["Session upserts, 500 per call, oldest first"]
```

- **A failure either fails the rows of one call, or stops the run.**
  - A call that the server answers with an error (another `4xx`, a `5xx` other than `503`, an answer that does not
    parse) fails only its rows. Each gets an attempt and waits `min(30 s × 2^attempts, 1 h)`, with ±20 % jitter. The
    run goes on with the next step.
  - No answer at all (the network), `429`, `503`, a `401` that remains after one refresh, and any other failure before
    a call stop the run. The worker then waits by the same formula, counted in failed runs, and at least the
    `Retry-After` (at most 1 h). A refresh that the server refuses sets `needs_reauth` and stops the worker for the
    account until a new pairing.
- **`last_synced_at`** is set at the end of a run in which no call failed its rows. A run that stopped, or that had a
  failed call, leaves it as it was.
- **Games that need identifying** are the games that are not deleted, have no mapping and have no `game.resolve` row.
  The worker drops the row of a `needs_decision` answer, so nothing else is stored.
- The worker emits `cloud-sync-changed` with `{ status, pending, last_synced_at, paused_reason?, last_error? }`. The UI
  shows "N changes waiting" in Settings → Cloud, and a small indicator in the app header while N is above 0.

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
| Access token expired (`401 auth.token_expired`) | Refresh, then retry once.                                               |
| Refresh response lost                     | Retry with the same refresh token within 2 minutes. The server returns the same new pair. The new refresh token is stored before the new access token is used. |
| Refresh token rejected (revoked, or replayed after the grace window) | Mark the account `needs_reauth`, delete the stored token, stop the worker, and show a banner with **Re-pair**. |
| Any other `401 auth.unauthenticated`      | Refresh once. A revoked device's refresh gets `401`, so the account goes to `needs_reauth` as above. |
| `429` or `503`                            | Wait at least as long as `Retry-After` says (at most 1 hour), then go on with the usual backoff. |
| A row rejected by the server checks       | Drop it from the outbox, log it, and record it in `sync_rejection` (the newest 200 per account), which the sync details show. Never retry it. |
| Server too old or too new (`api_version`), or desktop too old | Pause the worker and show a version message. No data is touched. Checked again on **Sync now** and at the next start. |
| `422` missing blobs on commit             | Upload the missing blobs, then retry the commit.                              |
| Device lost `can_upload`                  | Pause snapshot uploads, keep the outbox entries, and show a notice.           |
| Mapping deleted on the server (`not_mapped`, `games.not_mapped`) | Clear the local mapping and run game mapping again. The sessions wait in the outbox. |

[ADR 0003]: ../decisions/0003-plain-http-allowed.md
[ADR 0010]: ../decisions/0010-rankings-count-every-source.md
[ADR 0033]: ../decisions/0033-external-links-through-fixed-link-ids.md
[ADR 0043]: ../decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md
[ADR 0044]: ../decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md
[ADR 0045]: ../decisions/0045-game-identity-and-mapping.md
[ADR 0047]: ../decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md
