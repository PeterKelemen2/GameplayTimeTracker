# 0045: Game identity and mapping: the resolve and map endpoints, catalog rows checked through the proxy, imported offsets, and the Identify game dialog

**Status:** Accepted (2026-12-18), amended by [ADR 0051](0051-m6-security-review-decisions.md)

## Context

The server must know which `user_game` a local game belongs to before it accepts the game's sessions
([sync.md § Game mapping]). [ADR 0005] makes the SGDB ID the identity anchor, and [cloud.md § Game identity] says how
catalog rows are made: checked against SGDB when the server has a key, unverified otherwise. M6 builds the mapping.

Open points: the exact request and answer of `games:resolve`, how the user's decision reaches the server, what a
re-identification moves, what the server does without SGDB, when the desktop resolves, and how the Identify game
dialog behaves.

Items marked (lead) were decided by the lead engineer during the M6 implementation planning, with the reason. The
other items were decided by the project owner or come from the docs.

## Decision

### Resolve

`POST /api/v1/devices/me/games:resolve` (bearer) takes at most 200 items:
`{ local_game_id, name, sgdb_id?, imported?: { legacy_key, seconds } }`. The name has 1 to 200 characters after trim,
with the same rules for invisible characters as a display name ([ADR 0042]).

- (lead) `process_names` from sync.md is dropped. Reason: the server stores no process names, so it has nothing to
  compare them with. Candidates rank by name similarity only.
- The answer has one entry per item, in the same order:
  - `mapped { user_game }`
  - `needs_decision { candidates }`: at most 10 of the user's `user_games`, identified and not, ranked by normalized
    name similarity
  - `rejected { code }`
- A game that is already mapped for this device answers `mapped`, so the call is idempotent.
- (lead) Except when the item's `sgdb_id` differs from the catalog game of the mapped user game (after merges). Then
  the item goes through the `sgdb_id` path below and replaces the mapping, and the server moves this device's sessions
  and offsets as `:map` does. Reason: a local `sgdb_id` change of a mapped game re-resolves the game (see "When to
  resolve"), so a plain "already mapped" answer would never remap it.
- With `sgdb_id`: find or create the catalog game, then find or create the `user_games` row for (user, game) (the
  partial unique index with `deleted_at IS NULL`), with the sent name as its display name, then the mapping. A merged
  catalog row resolves to its `merged_into_game_id`.
- The server does not search SGDB during this call ([sync.md § Game mapping]).

### Catalog rows

The owner chose the proxy part of [ADR 0046] for M6.

- With `GTT_SGDB_API_KEY` set, an unknown SGDB ID is looked up through the proxy cache. If SGDB does not know it, the
  item is `rejected { code: "games.sgdb_unknown" }`. If it does, the `games` row gets SGDB's name and release year and
  `verified_at = now()`.
- Without a key, the row is made from the sent name, with `verified_at = NULL`.
- (lead) When the proxy cannot answer (busy, an upstream failure), the row is made from the sent name, unverified, as
  without a key, and the job below checks it later. One resolve call stops asking SGDB after 10 s and makes the rest
  of its new rows the same way. Reason: `rejected` is permanent, so a transient outage must not reject a game; an
  unverified row stays out of shared stats, so a made-up ID gains nothing; and the global upstream limit (2 a second)
  would otherwise make a first sync of 200 identified games outlast the 30 s request timeout.
- (lead) Each SGDB lookup of a new ID made by `games:resolve` or `:map` counts against the user's SGDB limit of
  [ADR 0046] (30 a minute, burst 10), as a proxy request does. When the user's budget is spent, the item takes the
  "cannot answer now" path above: the row is made unverified, never rejected. Reason: the global upstream limit is
  shared by every user, so one user's desktop must not take all of it; the hourly job checks the row later.
- (lead) Each user may add at most 200 new catalog rows an hour, burst 400 (in process, per replica, like the other
  limits). An item that needs a new row when the budget is spent stops the call: the server answers `429 rate_limited`
  with `Retry-After`, and processes no later item. The items done before it stay done. Resolve is idempotent, so the
  desktop's retry goes on from there. `:map` answers the same `429`. Reason: the catalog is shared, and without a key
  every made-up ID makes a row; the burst covers a first sync of a large library.
- (lead) A background job runs hourly, only with a key, and checks up to 50 unverified rows per run, the least
  recently checked first. A row that SGDB knows gets `verified_at`, and SGDB's name and release year replace the
  ones that the row was made with; each user's `user_games.display_name` keeps that user's name. (lead) Reason: the
  first desktop to send an ID names the shared row, so a verified row must not keep a made-up name. A run stops when
  the proxy cannot answer. A row that SGDB
  does not know stays unverified and is logged; the admin merge comes in M8. Reason: a key that the admin adds later
  verifies the old rows without flooding SGDB, inside the global upstream limit.

### The decision endpoint

`POST /api/v1/devices/me/games/{local_game_id}:map` (bearer) takes exactly one of `{ user_game_id }`, `{ sgdb_id }` or
`{ unidentified: true }`, plus `name` and `imported?`.

- A `user_game_id` of another user, or of a deleted user game, is `404`.
- `unidentified` creates a new `user_games` row with `game_id = NULL`.
- It creates or replaces the mapping.
- (lead) Replacing a mapping (a re-identify from the desktop) moves this device's `game_sessions` and
  `imported_offsets` of the old user game to the new one, in one transaction. Reason: the user said that the local
  game is another game, so its history goes with it. Other devices' rows stay where they are.

### Listing user games

`GET /api/v1/user-games` (cookie or bearer, `AuthAny` of [ADR 0043]) returns the user's user games:
`id, display_name, game_id, sgdb_id, verified, created_at`. The Identify game dialog and the web UI use it.

### Imported offsets

- Sent with resolve or map. Stored with `INSERT … ON CONFLICT (user_id, legacy_key) DO NOTHING`, and only once the game
  is mapped.
- `seconds` is 0 to 360 000 000; anything else makes the item `rejected { code: "games.offset_out_of_range" }`.

### The Identify game dialog (desktop)

- It shows the server's candidates, a filter over all the user's user games, SGDB search results, and **Keep as
  unidentified**.
- SGDB search goes through the cloud proxy when `server-info.sgdb_proxy` is `true`, else through the user's own key;
  without either, a note says that search is off ([ADR 0046]).
- It warns plainly, before any pick, that a wrong or missing identification attaches the game to the wrong shared stats
  and save history ([ADR 0020], [ADR 0024]).
- Picking an identified user game or an SGDB result sets the local `sgdb_id`. A local `sgdb_id` conflict
  (`game.conflict`) is shown with the other game's name.
- It opens from the list "Games that need identifying" in Settings → Cloud, and from the game page ("Cloud: not
  identified", or **Change…**). (lead) It never opens on its own. Reason: a first sync with many unidentified games
  must not bury the user in dialogs.

### When the desktop resolves

(lead) The outbox entry `game.resolve` is written:

- on connect, for every game that is not deleted
- when a game is created
- when the local `sgdb_id` of a mapped game changes; the server then remaps (see above)
- when a deleted game is restored ([ADR 0050])

Local renames do not reach the server in M6. Soft-deleted games are not resolved; their sessions wait in the outbox.
Reason: these are the only events that change what the server needs to know, and a rename changes only a display
name that the user can keep apart on each side.

### A mapping that is gone

(lead) The server answers `games.not_mapped` for a session or a map call whose mapping no longer exists. The desktop
then clears its local mapping and writes `game.resolve` again ([sync.md § Failure matrix]). Reason: the desktop
recovers on its own, and no data is dropped.

### Audit

None. These are the user's own data, not admin writes.

## Consequences

- A first sync with hundreds of games takes a few resolve calls. Games with an SGDB ID map at once; the rest wait for
  the user in a list, not in pop-ups.
- Without a server key, catalog rows are unverified and stay out of shared stats until a key is set and the job checks
  them.
- Re-identifying a game moves its history on the server for this device only. A second PC that maps the same game
  differently keeps its own mapping.
- A rename on the desktop does not change the server's display name in M6.

[ADR 0005]: 0005-sgdb-game-identity.md
[ADR 0020]: 0020-sgdb-images-and-game-identity.md
[ADR 0024]: 0024-export-format-and-import-safety-in-m3.md
[ADR 0042]: 0042-m5-security-review-decisions.md
[ADR 0043]: 0043-desktop-pairing-oauth-devices-token-rotation-revocation.md
[ADR 0046]: 0046-sgdb-proxy-search-and-game-lookup-in-m6.md
[ADR 0050]: 0050-the-deleted-games-view-on-the-desktop.md
[cloud.md § Game identity]: ../architecture/cloud.md#game-identity
[sync.md § Failure matrix]: ../architecture/sync.md#failure-matrix
[sync.md § Game mapping]: ../architecture/sync.md#game-mapping
