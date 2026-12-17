# 0020: SteamGridDB images and game identity in M2

**Status:** Accepted (2026-12-16). Amended by [ADR 0024](0024-export-format-and-import-safety-in-m3.md): export and
import do not carry `icon_source`.

## Context

M2 fetches icons and hero images from SteamGridDB with the user's own API key
([desktop.md § Assets](../architecture/desktop.md#assets-icons-and-hero-images)). Two questions were open.

**Identity.** [ADR 0005] makes `game.sgdb_id` the game's identity for shared stats on the cloud: a game with an ID
maps to that catalog game automatically. A refresh that has no ID must find the game first, and the only way is a
search by the game's name. The top search result is often right, but not always: "Doom" finds the 1993 game and the
2016 game, and a name the user typed freely ("GTA SA") can find something else. An ID stored from a wrong result
would later attach the user's playtime to another game's shared stats, without the user ever choosing it.

**Icon hints.** [ADR 0019] gives each imported shortcut an optional icon hint: an icon file with an index, or an icon
theme name. The add-game flow reads it once. But the user can ask for **Icon from the executable** again later, and a
game added from a Steam, Heroic or Lutris shortcut often has no executable of its own: its launch config is a URI
(`steam://rungameid/570`), and its icon is only in the hint. Without the hint, that refresh finds nothing.

## Decision

### A name search does not set the identity

- `assets_refresh(game_id, mode)` with the mode `sgdb_full` uses `game.sgdb_id` when it is set. When it is not, it
  searches by the game's name and takes the **top result's images**, but it does **not** store that result's ID.
- Only an explicit pick by the user sets `game.sgdb_id`: the UI searches with `assets_sgdb_search(query)`, shows the
  candidates (name, release year, verified flag), and calls `assets_set_sgdb_id(game_id, id)` for the one the user
  picks. `null` removes it. The UI warns, before the pick, that a wrong pick attaches the game to the wrong shared
  stats later.
- `game.sgdb_id` stays unique. A second game with the same ID is refused with `game.conflict`, which names the game
  that has it.
- SGDB is asked only when a key is stored (`sgdb.no_key` otherwise). There is no cloud proxy in M2.
- The automatic choice after a game is added follows `assets.prefer_sgdb`: with the setting on and a key stored,
  SGDB first, then the executable's icon for what SGDB did not have; otherwise the executable's icon first, then SGDB.
  It never sets `sgdb_id` either.

### The icon hint is kept

- Migration `0006` adds a nullable `game.icon_source` column. It holds the hint as JSON:
  `{"file":{"path":"…","index":0}}` or `{"theme":{"name":"…"}}`. A `CHECK` keeps it valid JSON of at most 64 KiB.
- The hint is checked as text before it is stored, like a typed launch target ([ADR 0014]): an absolute path, no UNC
  or device path on Windows, no control or invisible characters; a theme name without `/` and not `.` or `..`. The
  core checks it again every time it reads it, and ignores a stored value that fails.
- **Icon from the executable** tries the stored hint first, then the default launch config's executable. A hint whose
  file is gone falls back to the executable.
- The executable is read only while the config's stored confirmation ([ADR 0018]) matches its current fields: the
  target was picked in the native picker, located with **Locate…**, or approved in the launcher's native dialog. The
  page can set a target to any path over IPC (`launch_configs_update`), and every such change voids the
  confirmation. Without this rule, a page could point the target at any image or program on the disk, refresh, and
  read the decoded pixels from the stored icon, which the asset protocol serves to the window. An unconfirmed target
  is not opened; without a hint the refresh fails with `assets.no_image`, and the message says to start the game
  once with **Play**.
- No IPC command sets the hint: it comes only from a shortcut the user picked in the native picker.
- A local file is opened only if it names a regular file, so a device node is never opened. On Linux it is opened
  without blocking, and the opened handle must be a regular file too.
- The add-game flow has one entry point, `Assets::populate_new_game(game_id, hint)`, which
  `Games::create_from_picked` starts in the background for every new game: it stores the hint (if any, and if it
  passes the checks; otherwise it is logged and dropped), then makes the automatic choice above. Its failures are
  logged only.

## Consequences

- A refresh without an ID can show the wrong game's images. That is visible, and the user fixes it with a pick or a
  custom image. It never changes shared stats, which matter more and are harder to see.
- Games stay unidentified until the user picks; the cloud sync flow of [ADR 0005] asks them then. A user who never
  picks loses nothing in M2.
- A pick is one more step in the UI. The SteamGridDB match picker on the game page offers it next to the refresh.
- `icon_source` is one more column that export and import (M3) must carry, and that the import review (M4) must
  check like a launch target: it names a file that the core reads.
- The hint and the confirmed executable are read, never run, and only files the user chose natively (the shortcut
  that named the hint, the program they picked, located or approved) are read for icons. The page cannot make the
  core read a file of its choice into an image it can see. UNC paths are refused, so a hint cannot make Windows
  connect to a host.
- A game whose default config changed over IPC, or that came from a shortcut with arguments and has no icon hint,
  gets no icon from its program until it was started once through the native confirmation.

[ADR 0005]: 0005-sgdb-game-identity.md
[ADR 0014]: 0014-file-paths-from-native-pickers.md
[ADR 0018]: 0018-launch-confirmations.md
[ADR 0019]: 0019-shortcut-import.md
