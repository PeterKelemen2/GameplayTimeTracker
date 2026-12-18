# 0050: The deleted-games view on the desktop: list, restore, and purge behind a native confirmation

**Status:** Accepted (2026-12-18)

## Context

Deleting a game keeps its sessions, its save backup config and its snapshots, and a replace import keeps every game
that has snapshots as a soft-deleted game ([ADR 0028]). No view listed deleted games, so the user could not reach
those backups or bring a game back ([desktop.md § Deleted games]). The open question asked where the view lives,
whether it can undelete a game, and whether and how it can purge one. The owner decided to build it in M6.

Items marked (lead) were decided by the lead engineer during the M6 implementation planning, with the reason. The
other items were decided by the project owner or come from the docs.

## Decision

### The list

Settings → Data gets **Deleted games**: a list of the soft-deleted games, each with its session count, total time and
snapshot count (`games_list_deleted`).

### Restore

`games_restore(id)` undeletes the game.

- (lead) Matchers and launch configs that a replace import removed stay gone. The game page's existing "no matcher"
  note then shows. Reason: the core cannot know what they were, and a game without a matcher is safe; it simply tracks
  nothing until the user adds one.
- (lead) A conflict with an active game (the same `sgdb_id`, or the same launch `target_key`) is refused with
  `game.conflict`, which names the other game. Reason: the rules that keep two active games apart must hold after a
  restore too ([ADR 0020]).
- Restore writes `game.resolve` to the outbox when a cloud account is `active` or `needs_reauth` ([ADR 0047]).
- The restored game's snapshots are reachable from its game page as usual.

### Purge

`games_purge_via_dialog(id)`:

- (lead) A native confirmation dialog in the shared dialog slot names the game, its session count and its snapshot
  count. Reason: a purge cannot be undone, and a script in the page must not be able to purge without the user
  ([desktop.md § Webview hardening]).
- Then one transaction deletes the snapshots' rows, the sessions, the configs, the matchers and the game. When an
  account exists, it also writes `session.delete` tombstones for the game's sessions and removes the game's
  `game_cloud_mapping`.
- Afterwards the game's images folder is removed, and blob garbage collection reclaims the blobs that no snapshot
  references any more ([ADR 0029]).
- Only a soft-deleted game can be purged; any other gets `game.not_deleted`.
- Like the other dialogs, a busy slot, **Cancel** or a closed dialog declines, and nothing changes.

## Consequences

- The backups of a deleted game, and of the games that a replace import kept, are reachable again.
- A restored game may need new matchers before it tracks again; its page says so.
- A purge frees the disk space of the game's snapshots, and removes its sessions from the server when the desktop is
  connected.

[ADR 0020]: 0020-sgdb-images-and-game-identity.md
[ADR 0028]: 0028-save-snapshots-and-restore.md
[ADR 0029]: 0029-retention-and-blob-garbage-collection.md
[ADR 0047]: 0047-session-sync-outbox-worker-batch-api-tombstones.md
[desktop.md § Deleted games]: ../architecture/desktop.md#deleted-games
[desktop.md § Webview hardening]: ../architecture/desktop.md#webview-hardening
