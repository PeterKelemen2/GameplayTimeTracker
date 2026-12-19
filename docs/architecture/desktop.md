# GTT Desktop

## Process model

GTT Desktop is a single process ([ADR 0001]). The Tauri shell starts the `desktop-core` runtime. The Vue UI runs in
the webview and talks to the core only through typed Tauri commands (request/response) and events (push).

The app keeps running in the system tray when the window is closed, so tracking continues. Quitting from the tray
stops tracking. `tauri-plugin-single-instance` is required: two instances would track every session twice.

| Module      | What it does                                                                  |
|-------------|-------------------------------------------------------------------------------|
| `db`        | SQLite pool, migrations, WAL mode                                             |
| `tracker`   | Process polling and the session state machine                                 |
| `sessions`  | Session persistence and crash recovery                                        |
| `games`     | Games, launch configs, process matchers, and adding a game from a picked file |
| `shortcuts` | Pure parsers for `.lnk`, `.url` and `.desktop` files ([ADR 0019])             |
| `launcher`  | Starts executables and URIs, with native launch confirmations ([ADR 0018])    |
| `assets`    | Icon extraction, hero generation, SGDB fetch, the image store                 |
| `themes`    | Theme profiles, the built-in themes, validation                               |
| `settings`  | The typed settings registry over `application_settings` and `user_settings`   |
| `secrets`   | Named secrets (the SGDB API key, the cloud refresh token) in the OS credential store |
| `stats`     | Playtime per local day, and all-time totals ([ADR 0022])                      |
| `transfer`  | JSON export and import, in merge and replace modes ([ADR 0024])               |
| `legacy`    | The importer for v2.0.0 data ([ADR 0027])                                     |
| `db_backup` | Copies of the database on exit and before an import ([ADR 0026])              |
| `backups`   | Save snapshots, restore, retention, blob garbage collection and the backups root ([ADR 0028], [ADR 0029], [ADR 0030]) |
| `cloud`     | The cloud account, pairing, game mapping, the sync outbox and its worker ([sync.md](sync.md)) |
| `events`    | The internal broadcast bus; the shell forwards it to the webview              |

The shell, not the core, opens external links ([ADR 0033]), the cloud's authorize page ([ADR 0044]) and drives the
updater ([ADR 0034]).

`desktop-core` exposes a `Core` handle (cheap to clone, `Arc` inside) that has one service per module. The Tauri shell
holds it in managed state. Tests build a `Core` on a temporary SQLite file, opened with the same settings as the app,
and a fake process source.

### Autostart

The setting `startup.launch_on_login` starts GTT when the user logs in. The shell applies it to the OS through
`tauri-plugin-autostart`:

- **Windows.** A value named `Gameplay Time Tracker` in the registry key
  `Software\Microsoft\Windows\CurrentVersion\Run`, with the quoted path of the executable and `--autostart`. The
  plugin tries the machine-wide key first and falls back to the current user's key when it has no administrator
  rights, so a normal run writes `HKCU`.
- **Linux.** An XDG autostart entry, `~/.config/autostart/Gameplay Time Tracker.desktop`, with `Exec=` the path of the
  executable (of the AppImage, when run from one) and `--autostart`.

Only Rust drives it. The webview has no `autostart:*` permission ([§ Webview hardening](#webview-hardening)), so a
script in the page cannot register a program to run at login. The page can only set the boolean setting, which the
core validates, and the shell then makes the OS match it:

```mermaid
flowchart TD
  trigger["Core opened, or settings-changed with startup.launch_on_login, or core-resync"] --> read[Read the setting]
  read --> ask{"Does the OS entry match it?"}
  ask -- yes --> nothing[Do nothing]
  ask -- "no: wanted, but off" --> enable[Enable the entry]
  ask -- "no: not wanted, but on" --> disable[Disable the entry]
  ask -- "cannot tell" --> warn["Log a warning, change nothing"]
```

- The event forwarder runs it, in order with the other reactions to core events, so two runs never overlap. The OS
  call runs on a blocking thread.
- The shell calls `enable` or `disable` only when the OS state differs. A failure is logged as a warning without a
  path (the text of the plugin's error can hold one, so it goes to the debug log). The stored setting is not changed
  and the UI is not told; the next start tries again.
- On Windows the plugin reports an entry that the user switched off in Task Manager (Startup apps) as not enabled,
  so the shell switches it on again at the next start while the setting is on.
- The plugin only compares whether the entry exists, not what it points to. An entry that names an old install path
  stays until the setting is turned off and on again.

`--autostart` does not decide whether the window shows: `startup.start_minimized` alone does that. It matters for a
second launch. When the OS starts a copy at login while an instance already runs, the single-instance handler would
normally raise the first instance's window. With the marker it does nothing, because nobody asked to see the window.
A launch by the user has no marker and shows it.

## Data locations

The app uses the platform's app directories (resolved through Tauri's path API), not `Documents/`:

| Purpose          | Windows                                     | Linux                                                  |
|------------------|---------------------------------------------|--------------------------------------------------------|
| Database         | `%APPDATA%\GameplayTimeTracker\gtt.db`      | `~/.local/share/GameplayTimeTracker/gtt.db`            |
| Secrets          | Windows Credential Manager                  | Secret Service, or `secrets.json` next to the database |
| Images           | `%APPDATA%\GameplayTimeTracker\images\`     | `~/.local/share/GameplayTimeTracker/images/`           |
| Database backups | `%APPDATA%\GameplayTimeTracker\backups\db\` | `~/.local/share/GameplayTimeTracker/backups/db/`       |
| Save backups     | `%APPDATA%\GameplayTimeTracker\backups\blobs\` by default | `~/.local/share/GameplayTimeTracker/backups/blobs/` by default |
| Logs             | `%LOCALAPPDATA%\GameplayTimeTracker\logs\`  | `~/.local/state/GameplayTimeTracker/logs/`             |

The database stores image paths relative to the images folder, and blobs by their hash, so the user can move the
backups root. The default backups root is `<data>/backups/`, where `<data>` is the folder of the database; the blobs
are in its `blobs/` folder. The user can move the root to another folder through a native picker, and the core then
moves the blobs ([ADR 0030]). Database backups always stay in `<data>/backups/db/`, also when the save backups root
moves ([ADR 0026]). On Linux the folders `backups/db/` and `blobs/` have mode `0700`, and each database backup and
each blob has mode `0600`.

If the database cannot be opened, the app shows a native error dialog that names the database and the log folder,
then quits. It does not start without tracking. For a corrupt file, the dialog also offers **Move it aside and start
fresh**: it renames the database (with its `-wal` and `-shm` files) to `gtt.db.corrupt-<UTC time>` and starts with a
new one.

## IPC surface

Commands and events are declared in Rust and exported with `tauri-specta`, which generates the TypeScript bindings.
The UI never calls `invoke` with a string literal. Each command is also named in
`apps/desktop/src-tauri/src/acl/command_names.rs` and granted to the main window in
`apps/desktop/src-tauri/capabilities/main.json`; tests in `acl.rs` fail when the three lists differ.

Every command returns its result, or the error `{ code, message, details? }` with a stable `code`. Commands that take a
file the user chooses end in `_via_picker`: Rust opens the native picker, and the page sends no path ([ADR 0014]).

- **Games.** `games_list`, `games_get(id)`, `games_add_via_picker` (an executable or a shortcut, [§ Launcher](#launcher);
  returns the new game, or `null` when the user cancels), `games_update(id, patch)`, `games_delete(id)`.
  - Deleted games ([§ Deleted games](#deleted-games), [ADR 0050]): `games_list_deleted()` returns the soft-deleted
    games with their session count, total time and snapshot count. `games_restore(id)` undeletes one and returns it.
    `games_purge_via_dialog(id)` asks in a native dialog and returns `purged` or `declined`.
- **Launch configs.** `launch_configs_list(game_id)`, `launch_configs_create(game_id, config)`,
  `launch_configs_update(id, patch)`, `launch_configs_delete(id)`, `launch_configs_set_default(id)`.
- **Matchers.** `processes_list(game_id)`, `processes_create(game_id, matcher)`, `processes_update(id, patch)`,
  `processes_delete(id)`.
- **Launcher.**
  - `launcher_launch(game_id, launch_config_id?)` starts a game and returns `launched` or `declined`.
  - `launcher_locate_via_picker(launch_config_id)` is **Locate…** for a missing program
    ([§ Missing executable](#missing-executable)). It takes no path. It returns `null` if the user cancels, else
    `{ config, suggestions }`.
- **Sessions** ([§ Manual sessions](#manual-sessions)).
  - `sessions_active()` returns the running sessions, for the live clocks.
  - `sessions_list(game_id, before?)` returns at most 200 sessions of a game: the running one first, then the newest.
    `before` is a `started_at` that pages back.
  - `sessions_add_manual(game_id, started_at, duration_s)` returns the new session. `started_at` is in epoch
    milliseconds.
  - `sessions_delete(id)` deletes an ended session.
- **Stats** ([§ Stats](#stats)).
  - `stats_daily(from, to, time_zone, game_id?)` returns `{ as_of, days }`, with one `{ date, ms }` for each local
    day.
  - `stats_totals()` returns the sum (`total_seconds`, `session_seconds`, `imported_seconds`) and `games`, one entry
    for each game with the same three numbers.
- **Transfer** ([§ Export, import and database backup](#export-import-and-database-backup)).
  - `transfer_export_via_picker()` returns `true` when the file is written, and `false` when the user cancels or
    another native dialog is open.
  - `transfer_import_via_picker(mode)` takes `mode` `merge` or `replace`. It returns
    `{ outcome: "imported", summary }`, `{ outcome: "declined" }` (the user did not approve), or `null` (the user
    cancelled, or another native dialog is open).
- **Legacy import** ([legacy-import.md](../legacy-import.md)).
  - `legacy_detect()` returns what the default location holds, or `null`. It writes nothing.
  - `legacy_import_detected()` imports from the default location (Windows only; on Linux it fails with
    `legacy.not_found`).
  - `legacy_import_via_picker()` opens a native folder picker and returns `null` when the user cancels.
  - Both imports show a native confirmation from Rust first. They return
    `{ outcome: "imported", summary, startup_shortcut }` or `{ outcome: "declined" }`. `startup_shortcut` says what
    happened to v2's Startup shortcut.
  - `legacy_offer_dismiss()` hides the library banner for good.
- **Settings.** `settings_get_all()`, `settings_set(key, value)` ([§ Settings](#settings)).
- **Secrets.** `secrets_sgdb_key_status()` returns `{ set, storage }`. `secrets_sgdb_key_set(key)` and
  `secrets_sgdb_key_clear()` change the SGDB API key. No command returns the key.
- **Themes** ([§ Themes](#themes)). `themes_list`, `themes_get(id)`, `themes_active`, `themes_set_active(id | null)`,
  `themes_create(name, document)`, `themes_update(id, patch)`, `themes_duplicate(id, name?)`, `themes_delete(id)`,
  `themes_import_via_picker` (the new theme and the repairs, or `null` on cancel) and `themes_export_via_picker(id)`
  (`true` when the file is written).
- **Assets** ([§ Assets](#assets-icons-and-hero-images)).
  - `assets_refresh(game_id, mode)` with `mode` one of `sgdb_full`, `hero_from_icon` or `icon_from_exe`. It returns
    `{ icon_updated, hero_updated }`.
  - `assets_set_custom_via_picker(game_id, kind)` and `assets_clear(game_id, kind)` with `kind` `icon` or `hero`.
    They return the changed game (`null` after a cancelled picker).
  - `assets_sgdb_search(query)` returns the candidates (ID, name, year, verified flag), never a URL or the key.
  - `assets_set_sgdb_id(game_id, sgdb_id | null)` returns the changed game.
- **Save backups** ([§ Local save backups](#local-save-backups), [ADR 0028]).
  - Config:
    - `backups_config_get(game_id)` returns the config, or `null` when the game has none.
    - `backups_config_set_save_path_via_picker(game_id)` opens a native folder picker, in the current save folder. The
      first pick creates the config with the defaults. It returns the config, or `null` when the user cancels or
      another native dialog is open.
    - `backups_config_update(game_id, patch)` takes `include_globs`, `exclude_globs`, `auto_enabled`,
      `min_session_minutes`, and `auto_keep_last`, `auto_keep_days`, `auto_keep_rule`, `manual_keep_last`,
      `manual_keep_days` and `manual_keep_rule` for the two retention policies. It has no save path. A field that is
      left out stays as it is, and `null` sets a limit or a glob list to none. It returns
      `{ outcome: "updated", config }`, or `{ outcome: "declined" }` when a change that makes a retention policy
      stricter was not approved in its native dialog ([§ The config](#the-config)).
    - `backups_config_clear(game_id)` deletes the config. The snapshots stay.
  - Snapshots:
    - `backups_snapshots_list(game_id)` returns the snapshots, newest first, also for a deleted game.
    - `backups_snapshot_files(snapshot_id, after?)` returns at most 500 files, in `relative_path` order, after the path
      `after`.
    - `backups_snapshot_create(game_id, note?)` takes a note of up to 200 characters. It returns
      `{ snapshot, skipped }`, with the first 100 files that the walk skipped and why.
    - `backups_snapshot_delete(id)` asks in a native dialog and returns `deleted` or `declined`.
  - Restore:
    - `backups_restore_preview(snapshot_id, exact)` decides nothing. It returns `{ write_count, write_bytes,
      delete_count, delete_paths, links_left }`: the files that the restore writes, and for an exact restore the files
      it deletes (at most 1000 listed) and the links it leaves (at most 100 listed).
    - `backups_restore(snapshot_id, exact)` asks in a native dialog from its own plan. It returns
      `{ outcome: "restored", summary }` or `{ outcome: "declined" }`. The summary has `files_written`,
      `files_deleted`, `links_left`, `not_deleted` and `pre_restore_snapshot_id` (`null` when the save folder held no
      file in the scope).
  - Root:
    - `backups_root_get()` returns `{ path, is_default, available }`.
    - `backups_root_change_via_picker()` opens a native folder picker and then a confirmation, and moves the blobs
      ([ADR 0030]). It returns `null` (the user cancelled, or another native dialog is open),
      `{ outcome: "declined" }`, or `{ outcome: "moved", root, left_behind }`.
- **Links.** `links_open(link)` opens one of a fixed list of web pages in the system browser. `link` is an ID
  (`release_v2`, `import_guide`, `releases`), never an address ([ADR 0033]). It returns `true` when the page opened,
  and `false` when the rate limit drops the call. It fails with `links.open_failed` when the OS cannot open the page.
- **Updates.** `updates_check()` checks for a new version and asks in a native dialog before it installs. It returns
  `up_to_date`, `declined`, `installing` or `opened_releases_page`, or fails with `updates.check_failed`,
  `updates.install_failed` or `updates.bad_signature` ([ADR 0034]). On a deb install, a releases page that cannot
  open fails with `links.open_failed`, as `links_open` does. After a question that the user did not approve
  (**Later**, or closed), a check from the page asks nothing for 10 minutes and returns `declined`; the check at
  start is not limited. Whether the app can replace itself comes from the bundle type compiled into the binary
  (`tauri::utils::platform::bundle_type()`, as the updater plugin reads it): AppImage and NSIS (or MSI) update
  themselves; a deb, another package or an unbundled build gets the releases page.
  - **The check at start** runs once, 10 seconds after the core opens, in release builds only and only while
    `updates.check_on_start` is on. It never shows an error. A latest release without `latest.json` (a 404) counts as
    "no update".
  - **The install.** After **Install**, the shell downloads the package (`update-status`), and the plugin checks its
    signature and the signed version. Then the shell waits until no restore or root move runs, shuts the app down as a
    normal quit does (the tracker ends its sessions, the daily database backup runs), and installs. The question
    says so when a game is running.

- **Cloud** ([sync.md](sync.md), [ADR 0044], [ADR 0045], [ADR 0047]). No command takes or returns a token; they return
  status objects only.
  - `cloud_status()` returns the account (`null` when there is none): `server_url`, `display_name`, `status`,
    `session_sync`, `plain_http`, where the refresh token is stored (`token_storage`: `keyring`, `file` or `null`),
    `pending_changes`, `last_connected_at`, `last_synced_at`, the reason for a pause (`paused_reason`), the error of
    the last run (`last_error`) and the answer to the backfill question (`backfill_choice`, `null` until the user
    answers).
  - `cloud_connect_begin(url, device_name)` takes the text the user typed and the device name. Rust normalizes the
    address, calls `server-info`, asks in a native dialog, opens the authorize page from Rust, waits for the loopback
    callback and exchanges the code. It returns `connected`, `declined` (the dialog), `cancelled` (Deny in the
    browser, or `cloud_connect_cancel`), or `other_user` with the number of waiting changes when the new pairing is
    for another remote user. `cloud_connect_replace(confirm)` answers that question: with `true` Rust asks in a native
    dialog that names the old server, the new account and the waiting changes, and on approval the old account row
    goes and the new one is stored; with `false` or a declined dialog the new device is revoked and nothing changes.
    A re-pair after `needs_reauth` is `cloud_connect_begin` with the stored address.
  - `cloud_connect_cancel()` cancels the pairing that waits for the browser: the loopback listener stops, and the
    waiting command returns `cancelled`.
  - `cloud_backfill(choice)` with `all`, `from_now` or `none`, after the first connect; the answer is kept.
    `cloud_set_session_sync(on)` and `cloud_upload_history()` change it later. Turning sync off drops the waiting
    session upserts, and tombstones still go out. `cloud_upload_history()` turns sync on and returns how many sessions
    it queued.
  - `cloud_sync_now()` runs one sync and returns when it ends; the result shows in `cloud_status` and
    `cloud-sync-changed`. It also runs after a version pause. `cloud_disconnect()` revokes this device (best effort,
    10 s), deletes the stored token and keeps the mappings and the outbox. `cloud_forget()` asks in a native dialog that names the server and
    the waiting changes, and returns `forgotten` or `declined`.
  - `cloud_account_change_url(url)` (`https` only) is a new pairing with the new address ([ADR 0044] § Change
    address): `server-info` there without a token, a native dialog that names the old and the new origin, then the
    pairing of `cloud_connect_begin` with `previous_device_id`. The stored address and the refresh token change only
    after the exchange succeeds. It returns the outcomes of `cloud_connect_begin`.
  - `cloud_games_unidentified()` lists the games that need identifying. `cloud_game_candidates(game_id)` asks the
    server for one game's candidates, and `cloud_user_games()` for all the user's user games.
    `cloud_game_map(game_id, choice)` sends the decision and returns the user game. `choice` is
    `{ kind: "user_game", user_game_id }`, `{ kind: "sgdb", sgdb_id }` or `{ kind: "unidentified" }`.
    `cloud_games_unidentified()` returns `[{ game_id, name }]`, and `cloud_game_candidates` returns
    `{ outcome: "mapped", user_game }`, `{ outcome: "needs_decision", candidates }` or `{ outcome: "rejected", code }`.
    `cloud_game_mapping(game_id)` returns the game's mapping, `{ user_game_id }`, or `null`; the desktop does not
    store the user game's name, so the game page gets it from `cloud_user_games`. SGDB search in the
    dialog is `assets_sgdb_search`, which uses the cloud proxy first ([ADR 0046]).
  - `cloud_rejections()` returns the rows of `sync_rejection`, newest first, for the sync details.
  - Cloud errors have the code `cloud.<name>` ([§ Errors](#errors)). `cloud_connect_begin`,
    `cloud_account_change_url`, `cloud_connect_replace` and `cloud_forget` open native dialogs in the shared slot, and
    a busy slot gives `declined`.

Events. The core's bus carries each one except `core-resync` and `update-status`, which the shell makes. The webview
may listen to them and may not emit any.

| Event              | Payload                                         | When                                                      |
|--------------------|-------------------------------------------------|-----------------------------------------------------------|
| `session-started`  | `{ session_id, game_id, started_at }`           | A tracked session reaches `tracking.min_session_s` and is written ([ADR 0013]) |
| `session-ended`    | `{ session_id, game_id, started_at, ended_at }` | No matching process is left after the grace period        |
| `games-changed`    | `{ game_ids }`                                  | Any change to games, configs or matchers; a manual session added or a session deleted; an import |
| `assets-changed`   | `{ game_id }`                                   | An icon or hero image was written or removed              |
| `settings-changed` | `{ keys }`                                      | A setting changed (including from another window, and by an import) |
| `theme-changed`    | `{ mode, resolved_id, color_scheme }`           | The active theme or its document changed: a new pin or System, an edit or delete of the pinned theme, a new OS setting in System mode, or an import that changed the active theme. The UI then calls `themes_active` |
| `backup-progress`  | `{ game_id, operation, done_files, total_files, done_bytes, total_bytes, finished }` | While a snapshot, restore, garbage collection or root move runs (`operation` is `snapshot`, `restore`, `gc` or `move`; `game_id` is `null` for `gc` and `move`). At most about 4 a second for each operation, and always a last one with `finished: true` ([ADR 0028]) |
| `backups-changed`  | `{ game_id }`                                   | A save backup config changed, or a snapshot was created or deleted (also by retention) |
| `update-status`    | `{ state, done_bytes, total_bytes }`            | The shell downloads (`downloading`) or installs (`installing`) an update that the user approved ([ADR 0034]). `total_bytes` is `null` when the server does not send the size. At most about 4 a second. The shell makes it, like `core-resync` |
| `cloud-sync-changed` | `{ status, pending, last_synced_at, paused_reason, last_error }` (`status` is `null` without an account; the last three are `null` when unset) | The account's status, the number of waiting changes or the last sync changed; the worker paused or failed a run ([ADR 0047]) |
| `core-resync`      | none                                            | The shell missed core events: reload all state            |

**Live clock.** The core does not send ticks. On `session-started`, the UI starts a local timer and shows
`now - started_at`. On `session-ended`, it stops the timer. On window open, the UI calls `sessions_active()` to
restore the timers of sessions that are already running.

### Webview hardening

Some IPC commands start programs (`launcher_launch`, and `updates_check` through the installer), write or delete
files (`themes_export_via_picker`, `transfer_export_via_picker`, `backups_restore`, `backups_snapshot_delete`,
`backups_root_change_via_picker`) or read files the user picks (`games_add_via_picker`,
`launcher_locate_via_picker`, `themes_import_via_picker`, `assets_set_custom_via_picker`,
`transfer_import_via_picker`, `legacy_import_via_picker`, and every snapshot of a save folder that
`backups_config_set_save_path_via_picker` set; `legacy_import_detected` reads two files from the folder that the OS
names for v2). A script injected into the webview could call them, so an XSS in the UI equals code execution on the
user's PC. `games_purge_via_dialog` deletes a game's data and images. Some commands also reach the network: the SGDB
commands, and from M6 `cloud_connect_begin`, `cloud_account_change_url`, `cloud_connect_replace`,
`cloud_disconnect`, `cloud_sync_now`, `cloud_game_candidates`, `cloud_user_games` and `cloud_game_map`. Each sends a
token or a secret only to SGDB or to the account's stored server address. A pairing (a connect, or Change address)
also talks to the address that the user confirmed in its native dialog, but sends it only the requests of that
pairing (`server-info`, and the code exchange with its own PKCE verifier), never a stored token
([ADR 0044] § Change address). `cloud_forget` and `cloud_connect_replace(true)` drop waiting changes only after a
native confirmation. The UI shows text from outside sources: SGDB names, imported themes, export files and v2 files, and
cloud data (user game names, device and display names).

- **CSP.** The Tauri config sets a strict CSP: `default-src 'self'; script-src 'self'; style-src 'self';
  img-src 'self' asset: http://asset.localhost data:; connect-src ipc: http://ipc.localhost; object-src 'none';
  base-uri 'none'; frame-src 'none'; form-action 'none'`. It allows no remote scripts, no inline scripts and no
  `eval`. `form-action` does not fall back to `default-src`, so it is set explicitly.
  - Tauri applies the CSP only to pages it serves. Under `tauri dev` the page comes from the Vite dev server, so
    Vite sends the same policy, relaxed only for inline styles and the HMR websocket.
- **Capabilities.** Tauri 2 capabilities grant the IPC commands to the main window only. The webview never navigates
  to a remote URL, and the shell refuses `window.open` and `target="_blank"` links. Plugins that only Rust uses
  (dialog, autostart, opener, updater) get no permission at all: the page cannot open a dialog, register a program
  to run at login, open an address or install an update. A test in `acl.rs` checks that `capabilities/main.json`
  names no permission of these plugins. The only event permissions are `listen` and `unlisten`, so the page cannot
  fake a core event.
- **External links by ID** ([ADR 0033]). The page calls `links_open(link)` with an ID from a fixed enum. Rust maps it
  to an `https` address on `github.com` from a table in the code, and opens it with the opener plugin, from Rust. A
  script in the page cannot choose an address, a query or a scheme, and a rate limit (one a second, 10 in 10 minutes)
  stops it from flooding the browser.
- **The pairing open** ([ADR 0044]) is the second, fixed kind of external address. `cloud_connect_begin` and
  `cloud_account_change_url` take only the text the user typed. Rust normalizes it, checks `server-info`, and asks in a native dialog that names the origin
  (with the plain-HTTP warning for `http`). Only after the user confirms does Rust build
  `<origin>/oauth/authorize?…` from the address it holds, and open it from Rust. The page never sends the authorize
  address and cannot choose its query. These opens share the rate limit of `links_open`.
- **Updates from Rust only** ([ADR 0034]). The shell checks for updates, asks in a native dialog, and installs only a
  package signed with the project's updater key.
- **The asset protocol reads the images folder only.** Its static scope in `tauri.conf.json` is empty, and the shell
  allows the images folder at runtime ([§ Assets](#assets-icons-and-hero-images)). The CSP names it in `img-src` only.
- **No `v-html`** ([frontend.md § Security rules](frontend.md#security-rules)). Vue then escapes all text from SGDB,
  imports and the cloud.
- **No secrets in the webview.** Tokens and API keys never cross the IPC boundary. The core talks to the cloud and to
  SGDB, and the UI never sees a token or a key.
- **Files come from native pickers** ([ADR 0014]). A command that needs a file the user chooses opens the picker
  from Rust and takes no path from the page. The webview has no dialog permission, and file drag and drop is off.
- **One native dialog at a time.** Every native dialog that the page can trigger shares one slot in the shell:
  - the pickers: add a game, **Locate…**, images, theme import and export, JSON export and import, and the folder
    pickers of the v2 import, of a save folder and of the backups root
  - the launch confirmation
  - the import reviews of the JSON import and of the v2 import, and the v2 import's Startup shortcut dialog
  - the confirmations of a restore, of a snapshot delete and of a stricter retention
  - the confirmation of a backups root move
  - the update question
  - the cloud connect confirmation, which names the server's origin, and the Change address confirmation, which
    names the old and the new origin ([ADR 0044])
  - the confirmations of Forget server and of replacing the account after `other_user`, which name the server and
    the number of waiting changes ([ADR 0044])
  - the confirmation of a game purge ([ADR 0050])

  A command that cannot claim the slot opens nothing and returns its "nothing happened" result (`null`, `false` or
  `declined`). A command that shows more than one dialog (a picker, then a confirmation) holds the slot throughout.
  So a script cannot stack dialogs, or open one over a confirmation to race the user's click.
- **Typed paths are checked in the core, as text.** A launch target, a working directory or an `exe_path` matcher
  must be absolute, and on Windows not a UNC or device path, so checking it never touches the network. The UI is not
  trusted to do it. The path that a picker returns for an import gets the same check. An import also refuses a link
  there, and never follows it. On Windows a link is a reparse point whose tag is a name surrogate
  (`IsReparseTagNameSurrogate`, bit 29 of the tag: symbolic links, junctions, mount points); other reparse points,
  such as OneDrive's cloud files placeholders, deduplicated or WOF compressed files, are plain files and folders. The
  tag is read on the open handle (`GetFileInformationByHandleEx(FileAttributeTagInfo)`), and the rule is one pure,
  tested function.
- **Save folders come from a picker or a reviewed import** ([ADR 0028]). No command takes a save path from the page.
  Every save path also passes the save path check: never a root, the home folder, a well-known user folder itself, a
  system folder, or GTT's own data, checked on the text and on the folder's resolved form. A restore asks in a native
  dialog, and writes and deletes only through folder handles that never follow a link. A retention change that could
  delete more snapshots asks in a native dialog too.

## Tracking

### Process source

Every `tracking.poll_interval_ms` (default 2000), the tracker gets a process snapshot through a `ProcessSource`
trait:

- The production implementation uses `sysinfo`. Each poll refreshes only the process list: PIDs, names and start
  times, without CPU or memory.
  - The executable path and the command line are read once for each new process, and cached by `(pid, start_time)`,
    because the OS can reuse a PID. The tracker refreshes only the new processes for this. A bulk refresh with
    `UpdateKind::OnlyIfNotSet` would retry every poll for processes it cannot read (other users' and protected
    system processes), and that is exactly the cost the cache is there to avoid.
  - A read that fails is cached too, as "unreadable".
  - On Linux, `execve` keeps the PID and the start time, so a launcher script that `exec`s the game would stay cached
    as the script. Each poll therefore compares the `/proc/<pid>/exe` link and `comm` with the cached ones, and reads
    the process again when either changed.
  - This matters on Windows. To read another process's command line, the app must open the process and read its
    memory. Doing that for 300 processes every 2 s would cost more than everything else the tracker does.
  - The command line is read only while at least one `cmdline_contains` matcher exists. On Linux, the tracker reads
    it for every new process anyway, because `argv[0]` comes from it and the read is cheap.
  - On Linux, a process whose `argv[0]` starts with a drive letter is a Wine or Proton process. While at least one
    `exe_path` or `exe_folder` matcher exists, the tracker also finds its Wine prefix and converts `argv[0]` to a Linux
    path ([§ Matchers](#matchers)). This is read once and cached with the rest of the process.
- The tracker leaves its own process out of every snapshot.
- On Windows, the cache key also carries the process's listed image name, so a reused PID that runs another program
  is read again.
- Tests use a scripted fake.

### Matchers

The tracker matches each process against `game_processes` rows. Each row is a matcher
([ADR 0015] for the kinds, the defaults and the Wine rules, [ADR 0016] for the order):

| Matcher kind       | UI label              | Matches when                                                               |
|--------------------|-----------------------|----------------------------------------------------------------------------|
| `exe_name`         | Program name          | A file name of the process (see below) equals the value                    |
| `exe_path`         | Program path          | A path of the process equals the value                                     |
| `exe_folder`       | Program folder        | A path of the process is in the folder or in a folder below it             |
| `cmdline_contains` | Command line contains | The command line contains the value (for Java and similar hosts)           |

**Names and paths of a process.**

- Windows: the image path and its file name.
- Linux: the `/proc/<pid>/exe` link and its file name, and `argv[0]`:
  - An absolute Linux path in `argv[0]` is used as it is.
  - A drive-letter path in `argv[0]` (`C:\...`, `C:/...`, with or without a `\\?\` prefix) comes from Wine or Proton,
    whose `exe` link is the Wine loader. The tracker takes the prefix from `WINEPREFIX` in `/proc/<pid>/environ`, else
    `STEAM_COMPAT_DATA_PATH` + `/pfx`, else `~/.wine`. It resolves `<prefix>/dosdevices/<letter>:` and appends the
    rest of the path with `/`. It reads no other environment variable, and it never stores or logs the environment.
    Drive letters are resolved for each new process, because Proton adds letters at launch time.
  - A file name with no folder in `argv[0]` gives a file name but no path.
- Do not match on `/proc/<pid>/comm`. The kernel cuts it to 15 characters, and programs rename it (Chromium-based
  launchers use `CrRendererMain`, games use thread names such as `GameThread`).

**Letter case.** On Windows, all names and paths compare without regard to case. On Linux they compare exactly, except
names and paths that come from a drive-letter `argv[0]`: Wine ignores case, so these compare without regard to case.

**The most specific match wins.** For each process, the tracker takes the first of these that matches at least one
game, and only those games count for the process:

1. `exe_path`
2. `exe_folder`, the deepest matching folder only
3. `exe_name` and `cmdline_contains`

So two copies of a game in different folders count separately, a game in a subfolder of another game's folder keeps
its own processes, and `exe_name` still matches when no path can be read (a protected process on Windows). Games with
the same path or the same folder all count.

**Default matchers.** Adding a game from an executable gives it two matchers: `exe_name` with the file name, and
`exe_folder` with the folder of the file. The exe that a user picks is often a stub that starts the real game from the
same folder or a folder below it, and the folder matcher catches both. On Linux, both values have symbolic links
resolved, as `/proc/<pid>/exe` has; the launch config keeps the path as picked.

If another game already has that folder as its `exe_folder`, the new game gets an `exe_path` matcher with the file's
path instead. It wins over the other game's folder, so two games in one folder are tracked separately.

There is no default folder matcher when the folder is too broad. The game page says why, and also when the game shares
its folder:

- a file-system root, a drive root, or a Wine prefix's `drive_c`
- the user's home folder
- a folder inside `/usr`, `/bin`, `/sbin`, `/lib`, `/lib64` or `/etc` on Linux, or inside a `windows` folder at the top
  of a drive or of a `drive_c`
- a `Program Files` or `Program Files (x86)` folder itself

`cmdline_contains` is never a default. On Linux the launch processes of Steam, Heroic and Lutris carry the game's path
in their command lines, and they start before the game.

Limits keep the matcher index small, so a hostile page cannot slow every poll: at most 32 matchers and 16 launch
configs per game, at most 64 `cmdline_contains` matchers in total, and at most 1024 characters per matcher value. A
`cmdline_contains` value needs at least 3 characters. An `exe_path` or `exe_folder` value gets the same text checks as
a launch target ([§ Webview hardening](#webview-hardening)), and an `exe_folder` value cannot be a root or a drive root,
which would match every process.

The tracker keeps an index of the matchers, and rebuilds it on `games-changed`:

- a hash map from the executable name to games (lower-cased where names compare without case)
- a hash map for exact paths
- a hash map for folders: the tracker looks up each folder above a process path, so the cost grows with the depth of
  the path, not with the number of folder matchers
- a short list of command-line matchers

Each poll is then one pass over the processes, not processes × matchers.

v2 matched on the executable name without its extension. The legacy importer gives each imported game one `exe_name`
matcher only, with the file name of its `exePath` and the extension, taken by Windows path rules
([legacy-import.md](../legacy-import.md#datajson--games)).

### Session state machine

The tracker tracks each game separately:

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Running: matching process seen
    Running --> Running: match seen again within grace period
    Running --> Idle: no match for grace period (ended_at = last_seen)
```

- **Start.** On the first poll that matches a game, the tracker starts a session in memory with `started_at = now`.
  When the session has lasted `tracking.min_session_s`, it inserts the `game_session` row with that `started_at`,
  `last_activity_at = now` and `ended_at = NULL`, then emits `session-started` ([ADR 0013]).
- **Heartbeat.** While the game runs, the tracker updates `last_seen` in memory on every poll, and writes
  `last_activity_at` to the database at most every `tracking.heartbeat_interval_s` (default 30 s).
- **End.** When no matching process is seen for `tracking.grace_period_ms` (default 2 polls), the tracker sets
  `ended_at = last_seen` and emits `session-ended`. The grace period covers launchers that restart the game process.
- **Several processes for one game** keep one session open as long as any one of them is alive. **Several games
  running at once** each get their own session.
- **Short sessions.** A session that ends before `tracking.min_session_s` (default 10 s) is dropped: nothing is
  written and no event is sent. This removes noise from crash-on-launch or a misconfigured matcher.

### Failure handling

- **Crash or power loss.** On startup, the core closes every session with `ended_at IS NULL` and sets
  `ended_at = last_activity_at`. At most one heartbeat interval of playtime is lost.
- **Sleep or hibernate.** On each poll, the tracker compares two clocks:
  - one that keeps running during suspend: `CLOCK_BOOTTIME` on Linux, `QueryInterruptTime` on Windows
  - one that stops during suspend: `CLOCK_MONOTONIC` on Linux, `QueryUnbiasedInterruptTime` on Windows

  If the first clock moved more than the second, plus 5 s, the system slept. The tracker closes any running sessions
  at the last poll before the gap. If the game still runs after resume, it opens a new session. Time spent asleep is
  never counted as playtime.

  A wall-clock check such as `gap > 3 × poll_interval` (6 s) is not used. A game that loads assets, or a busy system,
  can delay the tracker task by that much, and the check would then split one session into two.
- **Clock changes.** Within one session, the tracker measures elapsed time with the clock that stops during suspend,
  and computes `ended_at = started_at + elapsed`. A manual clock change then cannot make a session negative or inflate
  it. Rust's `Instant` is not used for this, because whether it counts suspended time depends on the platform.

### Manual sessions

v2 let users edit total playtime by hand. The rewrite does not allow that. Instead, the user can add a manual session
(`source = 'manual'`) with a start time and duration, and can delete sessions. The v2 importer adds one session per
game with `source = 'imported'`, when the game's last session is usable ([legacy-import.md](../legacy-import.md#playtime)).
Totals always equal the sum of sessions plus `game.imported_seconds` ([ADR 0009]).

The rules are in [ADR 0025]:

- `sessions_add_manual(game_id, started_at, duration_s)`: 1 s to 7 days, starting no earlier than 2000-01-01 and
  ending no later than now. A value outside these bounds is `validation.invalid`, with the field in the details. The
  game must exist and not be deleted (`game.not_found`). The core stores `last_activity_at = ended_at` and the
  visibility `public`.
- The core refuses a manual session that overlaps a session of the same game, of any source, with
  `session.overlap`. Sessions are half-open intervals. The check includes the running session and the session the
  tracker holds in memory before it is written ([ADR 0013]): the tracker shares a list of its unwritten sessions with
  the core under a lock, so the check has no race. The error's details name the first overlapping session by its
  `session_id`, `started_at`, `ended_at` (`null` while it runs) and `source`. An hour of play then never counts twice
  on one PC. The cloud also merges overlaps between PCs ([ADR 0010]).
- `sessions_list(game_id, before?)` returns at most 200 sessions, the running one first and then the newest. It works
  for a deleted game too.
- `sessions_delete(id)` deletes a session of any source, also of a soft-deleted game. A running session is refused
  with `session.running`, and the ID of a session that the tracker has not written yet is `session.not_found`. There
  is no undo.
- Adding and deleting emit `games-changed` with the game's id, so totals and stats reload. They emit no
  `session-started` or `session-ended`: the live clocks listen to those, and they mean that the tracker saw a game
  start or stop.

## Stats

- `stats_daily(from, to, time_zone, game_id?)` splits each session at the start of each local day in the requested
  IANA time zone, then sums per day in milliseconds ([ADR 0022]). A session from 22:00 to 03:00 adds 2 h to day 1
  and 3 h to day 2. This replaces the v2 rule that carried time past 24 h over to the next day.
  - A day runs from the first instant of its date to the first instant of the next date: 23 h or 25 h on DST days,
    and a date with no midnight (a DST gap at 00:00) starts at its first instant.
  - `from` and `to` are dates in the exact form `YYYY-MM-DD`, both included, at most 366 days. The result has one
    entry for each date, also for days with no playtime. The zone must be in the time zone database: the system's on
    Linux, one built into the app on Windows (`jiff`). Its name is checked as text first: 1 to 64 ASCII letters,
    digits and `_ + - /`, with no leading `/`. A POSIX TZ string or a fixed offset is refused. Any failed check is
    `validation.invalid`, with the field in the details.
  - Without `game_id`, it sums every game that is not deleted. With one, it shows that game, also a deleted one
    (`game.not_found` for an unknown game).
  - A running session counts up to now; the response's `as_of` says when that was. A session that the tracker holds
    in memory and has not written yet is not counted.
- `stats_totals()` returns the all-time totals of the `game_totals` view for every game that is not deleted. Like the
  view, it counts ended sessions only, and the UI adds the running time from its clock.
- The stats page draws the days as an SVG bar chart, with a table as its text alternative ([ADR 0023]). It sends the
  zone from `Intl.DateTimeFormat().resolvedOptions().timeZone`. The week starts on the setting `stats.week_start`.
- All sessions are kept. The 7-day limit from v2 is gone. Indexes on `(game_id, started_at)` and
  `(local_user_id, started_at)` keep range queries fast. Each session row takes about 100 bytes, so 10 years of
  daily play is well under 1 MB.
- Stats exclude `imported_seconds` from daily charts, because that time has no date. Totals include it. The imported
  last session of a v2 game is a session, so it counts on its day.

## Launcher

Each game has zero or more `game_launch_config` rows. One of them is the default.

| `kind`       | Behavior                                                                                          |
|--------------|---------------------------------------------------------------------------------------------------|
| `executable` | Spawns `target` with the parsed `launch_arguments` in `working_directory`. The child is detached, so closing GTT does not kill the game. |
| `uri`        | Opens a URI through the OS (`steam://rungameid/…`, `heroic://…`). Tracking then depends only on matchers. |

- **URI schemes** ([ADR 0018]). The OS hands a URI to whatever program registered its scheme, and some built-in
  handlers are dangerous (`file:`, `ms-msdt:`, `search-ms:`). The launcher opens a game launcher's URI without asking
  only when the whole URI is that launcher's strict "start or show this game" form, with nothing after the ID
  (`steam://rungameid/<digits>`, `steam://run/<digits>`, `heroic://launch/<runner>/<app>`, `lutris:rungameid/<digits>`,
  …; the list is in [ADR 0018]). Every other URI of a launcher scheme (`steam://openurl/…`, `steam://run/<id>//<args>`)
  asks like an unknown scheme, and so does every Epic, EA and Origin URI, which have no strict form. It never opens a refused list of schemes that run code or open
  files (`ms-msdt`, `search-ms`, `shell`, `file`, …), not even after a confirmation (`launcher.scheme_refused`). Any
  other scheme, `http` and `https` included, needs a one-time confirmation for each launch config, and the
  confirmation shows the full URI. Linux opens it with `xdg-open` and the URI as its only argument; Windows with
  `ShellExecuteW`.
- **Confirmation** ([ADR 0014], [ADR 0018]). Any confirmation the launcher asks for is a native dialog opened from
  Rust, modal to the main window, never a webview modal. It is needed for a URI that is not a strict game start, and
  for any config whose stored confirmation does not match its current fields. It shows the full target, the
  arguments and the working directory, then the game and the config, each on its own labelled line. The core stores it in
  `confirmed_hash` as a SHA-256 over the config's kind, target, arguments and working directory, each length-prefixed.
  It cannot be read or set over IPC, and any change through `launch_configs_update` clears it.
  - A config that Rust creates from a native pick (the default config of `games_add_via_picker`) starts confirmed.
    From a picked shortcut, only a config that is exactly what picking its program would give does: the game's own
    program, no arguments, and a working directory that is empty or the program's folder (the **Locate…** rule).
    Arguments, another folder, a wrapper or a URI start unconfirmed, because the user never saw what the shortcut
    runs ([ADR 0019]). A config created over IPC starts
    unconfirmed. **Locate…** keeps or gives a confirmation under the rule in [Missing executable](#missing-executable).
  - Only one confirmation is open at a time. A declined confirmation returns the outcome `declined`, which is no
    error.
- **Checked again at launch.** A stored launch config may have been written by a hostile page, so the launcher runs
  the text checks of a saved config again (absolute, no UNC or device path, `.exe` on Windows, no control or format
  characters, a valid URI). Then the target must be a regular file, with an execute bit on Linux, and the working
  directory, if set, an existing folder. The default working directory is the target's folder.
- **Detached.** On Linux the child starts in a new session with its standard handles on `/dev/null` and every other
  inherited descriptor close-on-exec; a thread reaps it, so no zombie stays while GTT runs. On Windows it gets a new
  process group and breaks away from GTT's job object when the job allows it. Closing GTT does not end the game.
- **Errors.** `launcher_launch(game_id, launch_config_id?)` returns `launched` or `declined`, or fails with one of
  `launcher.no_launch_config`, `launcher.invalid_config`, `launcher.target_missing`, `launcher.not_executable`,
  `launcher.working_directory_missing`, `launcher.scheme_refused`, `launcher.restore_running` (a restore of the
  game's saves runs, [ADR 0028]) or `launcher.spawn_failed`. The details name the `launch_config_id` and the
  `game_id`; messages never hold the target.
- **A Windows `.exe` on Linux.** A Windows program picked on Linux (a Wine or Proton game, or a v2 import's path) has
  no execute bit, so Play fails with `launcher.not_executable` ([ADR 0018]). When the target's name ends in `.exe`
  (any case), the error's details carry `windows_exe: true`. The page then says what works instead: add the game
  through its launcher's link (Steam, Heroic, Lutris and others), or through the `.desktop` shortcut that Wine made
  for it. Launching through Wine itself is in the [Backlog](../roadmap.md#backlog).
- **Shortcuts** ([ADR 0019]). `games_add_via_picker` also takes a shortcut file, told by its extension, and resolves
  it to an executable (path, arguments, working directory) or to a URI. The picker offers `.exe`, `.lnk` and `.url`
  files on Windows, and every file on Linux, where `.desktop` and `.url` files are shortcuts. A `.lnk` on Linux, a
  `.desktop` on Windows, and a `.url` that starts a program on Linux are refused. The Windows dialog resolves a `.lnk`
  itself and returns its target, which is added as a picked exe without the link's arguments. Adding an executable
  uses it directly.
  - `.lnk`: the target from the `EnvironmentVariableDataBlock` (with `%VAR%` expanded for a fixed list of folder
    variables) or from `LinkInfo`, as v2 did; the stored arguments and working directory. A link to a folder, to a
    file that is not an `.exe`, to a network share, or to a shell item without a path is refused.
  - `.url`: `URL=`. A `file:` URL to a local `.exe` is an executable; any other URI stays a URI.
  - `.desktop`: `Exec`, read with the spec's quoting and escapes (never a shell), with the field codes (`%f`, `%u`,
    …) removed; a bare program name is looked up in `PATH`. `Path` is the working directory. Shell syntax outside
    quotes (`'`, `$`, `;`, `|`, …) is refused. A launcher hand-off (`xdg-open <uri>`, `steam steam://…`,
    `env … lutris lutris:…`, `flatpak run <launcher> <uri>`) becomes a URI. `Type=Link` gives its `URL`.
  - Every value gets the text checks of a typed launch config ([§ Webview hardening](#webview-hardening)). The files
    are read with a cap: 1 MiB for `.lnk`, 64 KiB for `.url` and `.desktop`.
  - The game is named after the `.desktop` `Name`, else the shortcut's file name. Its one default config starts
    confirmed only if it is what picking the program would give (no wrapper, no arguments, no other working
    directory). Anything else asks on the first Play, with the full target, arguments and working directory; a URI
    asks unless it is a strict game start.
  - A shortcut to the game's own exe gets the default matchers of a picked exe ([§ Matchers](#matchers)), and the same
    duplicate check. A wrapper (`env`, `flatpak`, `wine`, `gamemoderun`, a game launcher, a shell) or a URI gets no
    matcher and no duplicate check. While such a game has no matcher, the game page says why
    (`no_folder_reason` is `wrapper` or `uri_launch`) and asks for a matcher for the game's own program.
  - The shortcut's icon (an icon file and index, or a `.desktop` icon theme name) is a hint for
    [§ Assets](#assets-icons-and-hero-images).
- **Argument parsing** ([ADR 0018]). Arguments are stored as the user typed them, and split at launch: on Windows
  with the Microsoft C runtime rules (quotes and backslashes as most programs read them), on Linux as POSIX shell
  words without any expansion (an unclosed quote is `launcher.invalid_config`). Nothing runs through a shell: `$VAR`,
  `;`, `|` and globs reach the program as plain text.

### Missing executable

If the target no longer exists when the user clicks Play, the launcher fails with
`launcher.target_missing`. The game page then opens a dialog that says the program was not found, and offers
**Locate…** and **Cancel**. The dialog is part of the page, because it confirms no launch. Launch confirmations stay
native. It is a modal dialog: the focus moves into it, Tab stays inside it, Escape closes it, and the focus goes back
to the Play button.

```mermaid
sequenceDiagram
    participant P as Game page
    participant C as Core
    participant D as Native picker
    P->>C: launcher_launch
    C-->>P: launcher.target_missing (launch_config_id)
    P->>C: launcher_locate_via_picker(launch_config_id)
    C->>C: nearest existing folder of the stored target
    C->>D: open in that folder, modal to the main window
    D-->>C: the picked file, or cancel
    C->>C: check the file, change the launch config
    C-->>P: config and matcher suggestions (null after a cancel)
    P->>C: processes_update for each suggestion the user keeps
    P->>C: launcher_launch (Play now)
```

- **The picker.** `launcher_locate_via_picker(launch_config_id)` takes no path. The core reads the stored target and
  checks it as text first ([§ Webview hardening](#webview-hardening)); if that fails, nothing is read and the picker
  opens where the system puts it. Otherwise the picker starts in the nearest parent of the target that exists as a
  folder. Rust opens it over the main window, with a `.exe` filter on Windows, through the same
  one-picker-at-a-time guard as `games_add_via_picker`. A cancel returns `null`, and the dialog stays open.
- **The change.** The picked file gets the checks of the add-game flow: text first, then an existing regular file that
  can be launched and is not GTT itself. The duplicate check holds: if another launch config already starts the
  file, the call fails with `game.conflict`. Only an `executable` config can be located. The config's `target`
  becomes the picked path, as picked. The working directory moves to the new folder if it was the old target's
  folder. An empty one stays empty (the launcher already uses the target's folder), and one of the user's own stays.
  The arguments stay. The call sends `games-changed`.
- **Confirmation.** The user chose the program in a native dialog, so the config is confirmed afterwards
  ([ADR 0018]), with one limit: nothing may be left that the user has not seen. The config is confirmed if it was
  confirmed before (the user approved its arguments and working directory in the launcher's dialog), or if it has no
  arguments and its working directory is empty or the new folder. Otherwise it stays unconfirmed, and the next Play
  asks, with the full fields in the dialog. Without this limit, a script could store arguments on a config with a
  missing target, wait for the user to locate the real game, and start it with those arguments and no question.
- **Matcher suggestions.** The default matchers of the old file ([§ Matchers](#matchers)) point at nothing now. The
  result lists the matchers of the game that equal the old file's values, each with the value that the new file
  gives. The core applies none of them. A suggestion has the `matcher_id` and the `kind`, the `old_value` and the
  `new_value`.

  | Matcher kind | Offered when it equals                                    | New value                                              |
  |--------------|-----------------------------------------------------------|--------------------------------------------------------|
  | `exe_name`   | the old file name                                         | the new file name                                      |
  | `exe_folder` | the old folder (as the tracker compares folders)          | the new folder, with links resolved on Linux           |
  | `exe_path`   | the old path                                              | the new path, with links resolved on Linux             |

  The old values are compared in the form that the default matchers have: on Linux, also with symbolic links
  resolved as far as the old path still exists. A suggestion is left out if the value did not change, if the new
  value fails the checks of a typed matcher, if the game already has a matcher with the new value, or, for a folder,
  if it is too broad or is another game's `exe_folder` ([ADR 0016]).
- **In the dialog.** After a pick, the dialog says which program GTT now starts. Each suggestion is a checkbox,
  checked, that reads "Update the program name matcher from `old.exe` to `new.exe`". **Update matchers** calls
  `processes_update` for each checked one and loads the game again. A matcher that fails stays in the list, with its
  error. **Play now** then starts the located config. The page shows paths as plain text: it never builds markup from
  them.

## Assets (icons and hero images)

Each game has at most one icon and one hero image. They live in the images folder (§ Data locations), one folder
per game:

```text
images/<game_id>/icon.<hash8>.png
images/<game_id>/hero.<hash8>.png
```

`<hash8>` is the first 8 hex digits of the SHA-256 of the PNG. A new image gets a new name, so the webview cache never
shows a stale one. `game.icon_path` and `game.hero_path` hold the path relative to the images folder. The core uses a
stored path only if it has exactly this shape, for the game's own folder; a value with `..`, a drive or any other name
never becomes a path that the core reads, deletes or sends to the UI. `games_list` and `games_get` send the absolute
path (`icon_file`, `hero_file`), and the UI turns it into an asset-protocol URL with `convertFileSrc`. Without an
icon, the UI shows the first letter of the name.

**Writing.** The core writes a temporary file in the game's folder, `fsync`s it, renames it to its final name, then
points the database at it. Only then does it remove the old version (and any temporary file a crash left). A crash in
between leaves an extra file, never a missing one. Each change of a game's images holds that game's lock, from the
first read to the event, so two refreshes of one game never interleave. Other games and other commands do not wait:
downloads are async, and decoding runs on the blocking pool. After each change the core emits `assets-changed`.

**Asset protocol.** `tauri.conf.json` enables Tauri's asset protocol with an **empty** static scope. After the core
opens, the shell allows the images folder, by its canonical path, recursively, and nothing else. The database, the
secrets file and the logs are outside that folder. Tauri resolves links and `..` before it checks the scope, so a link
in the folder that points elsewhere is refused, and it does not serve dot files (the temporary files). The CSP names
the asset protocol in `img-src` only.

Sources, in the order the setting `assets.prefer_sgdb` selects:

1. **SteamGridDB** (`assets_refresh` with the mode `sgdb_full`). The core uses `game.sgdb_id` if one is set; otherwise it
   searches by the game's name and takes the top result. It downloads the best icon and the best hero; each one that
   fails leaves the other. It asks SGDB only when the user's API key is stored (`sgdb.no_key` otherwise); the cloud
   proxy serves images from M8 ([cloud.md § SGDB proxy](cloud.md#steamgriddb-proxy)). From M6, `assets_sgdb_search`
   and the game lookup go through the connected cloud proxy first when `server-info.sgdb_proxy` is `true`, then the
   user's key ([ADR 0046]). **A name search never stores
   `sgdb_id`**: only the user's explicit pick does (`assets_sgdb_search`, then `assets_set_sgdb_id`), because the ID
   is the game's identity for shared stats ([ADR 0005], [ADR 0020]). The UI warns that a wrong pick attaches the game
   to the wrong shared stats.
2. **Local icon** (the mode `icon_from_exe`). First the icon hint of the shortcut the game was added from, kept in
   `game.icon_source` ([ADR 0019], [ADR 0020]); then the default launch config's executable, but only while its
   stored confirmation matches its fields (picked, located, or approved in the launcher's dialog). The page can set
   a target over IPC, and the icon's pixels reach the page, so an unconfirmed target is not read
   (`assets.no_image`).
   - A PE file (`.exe`, `.dll`, also on Linux) is read with `pelite`: the group icon at the hint's index (the first
     group without one), and in it the largest entry, then the highest bit depth. The core reads only the headers
     (64 KiB) and the resource section (at most 32 MiB), never the whole file and never through a memory map. Each
     entry is at most 4 MiB. A PNG entry is decoded as it is; a BMP entry gets the ICO header it lacks. If the best
     entry does not decode, the next is tried, up to 4. The headers are checked before `pelite` sees them, so that it
     never makes a misaligned reference.
   - An image file (PNG, JPEG, WebP or ICO by its content, at most 20 MiB) is decoded.
   - An icon theme name (from a `.desktop` file, Linux only) is looked up in the `hicolor` theme, PNG sizes from
     512×512 down to 32×32, under `$XDG_DATA_HOME/icons` and at most 16 `$XDG_DATA_DIRS` entries, then
     `/usr/share/pixmaps`. SVG icons are skipped: the core has no rasteriser.
   - A native ELF program has no icon. Every path is checked as text first, like a typed launch target ([ADR 0014]).
     It must name a regular file before it is opened, so a device node is never opened; then it is opened without
     blocking, and the opened handle must be a regular file too.
3. **Generated hero** (the mode `hero_from_icon`). `assets::hero::generate` makes a 1920×620 banner from the stored icon. This
   reproduces v2's "Hero Local" option in Rust with the `image` crate:

   ```mermaid
   flowchart LR
       icon[Icon] --> crop["Cover crop<br/>(banner aspect)"]
       crop --> small["Scale to 240×78"]
       small --> blur[Blur]
       blur --> big["Scale up to 1920×620"]
       big --> dark["Darken with a gradient"]
       dark --> draw["Draw the sharp icon<br/>in the middle"]
   ```

   The blur runs at the small size, and the result is then scaled up. It looks the same, and a Gaussian blur at full
   size costs many times more. The gradient is dimmer toward the bottom (where a card's text goes) and toward the left
   and right edges, so light text on the banner stays readable. The sharp icon is centred, so it survives the centred
   crop that a narrow card applies to the banner. It is enlarged at most 2×, and it stays inside a box of half the
   banner's width and 60% of its height. Transparent icons are handled in premultiplied alpha, so an invisible pixel's
   colour cannot darken the blur or leave a fringe; what the icon does not cover shows a fixed dark backdrop, because
   the core does not know the theme. The function cannot fail, and it is bounded for every image the decoder returns
   (1×1, a fully transparent icon, a 1×4096 strip, 8192×8192): it makes one pass over the icon's pixels without a
   buffer of that size, and the rest works at a fixed size. It uses integer arithmetic for the blur, the gradient and
   the compositing, so the same icon gives the same PNG, and the same file name, every time: a second refresh writes
   no new file.
4. **Default images**, drawn by the UI, not by the core. The default hero is the active theme's card background
   (`--card-background`: a gradient from `colors.cardStart` to `colors.cardEnd`, or a flat `cardStart` when the theme
   turns gradients off), so every theme gets a matching one, and text on it needs no new contrast pair. The default
   icon is a tile with the game's first letter. The UI puts a stored hero over the default (`heroBackground()` in
   `assets.ts`), so the default also shows when a file does not load. No picture file is bundled.

**After a game is added** (`Games::create_from_picked`, for an executable or a shortcut), the core runs the automatic
choice in the background, `Assets::populate_new_game(game_id, hint)`. It first stores the shortcut's icon hint, if
there is one and it passes the checks. Then, with `assets.prefer_sgdb` on and a key stored: SGDB, then the local icon
and the generated hero for what SGDB did not have. Otherwise: the local icon and the generated hero, then SGDB (with a
key) for what is still missing, so a game that starts through a URI or a wrapper still gets SGDB images. A source that
fails is logged and skipped.

The refresh options from v2 (`Full SGDB`, `Hero Local`, `Icon Local`) map to `assets_refresh(mode)`. The user can
also set a custom image: `assets_set_custom_via_picker(game_id, kind)` opens a native picker from Rust (PNG, JPEG,
WebP, ICO) and takes no path from the page ([ADR 0014]). `assets_clear(game_id, kind)` removes an image.

**Game page.** The *Images* section of the game page shows the hero banner, then the icon and the hero image, each with
its actions ([frontend.md § Game page](frontend.md#game-page-desktop)):

- **Refresh images** (a menu): *Icon from the program* (`icon_from_exe`), *Hero image from the icon*
  (`hero_from_icon`, needs an icon) and, only when an API key is stored, *Icon and hero image from SteamGridDB*
  (`sgdb_full`). The page learns whether a key is stored from `secrets_sgdb_key_status`. Without a key, it points to
  Settings.
- **Choose icon… / Choose hero image…** (`assets_set_custom_via_picker`) and **Remove** (`assets_clear`).
- **SteamGridDB match**, shown only with a key: the user searches (`assets_sgdb_search`, by default for the game's
  name), chooses a result, and **reads the wrong-pick warning before** the page calls `assets_set_sgdb_id`
  ([ADR 0005], [ADR 0020]). The same step offers to download the match's images (a checkbox, checked), because setting
  the ID fetches none. A match can also be removed. The page never sets an ID on its own.
- The page loads the game again on `assets-changed`, so a new image shows without a reload. Settings has the toggle
  for `assets.prefer_sgdb` ("Game images", after the key).

**Limits.** Every image goes through the same checks:

- All image decoding, encoding and resizing runs on the blocking thread pool (`spawn_blocking`). It never runs on the
  async runtime that also runs the tracker.
- Every image is untrusted: SGDB downloads, user files, PE icon resources, icon files of shortcuts, and the core's own
  files read back. Its format comes from its first bytes and must be one the caller allows. The `image` crate is built
  with the PNG, JPEG, WebP and ICO decoders only (ICO brings BMP for its entries; a standalone BMP is refused).
- Images are decoded with `image::Limits` (at most 8192×8192 pixels and 256 MiB of memory). A broken or hostile file,
  such as a decompression bomb, then cannot exhaust memory.
- Every image is re-encoded as a new PNG with only its pixels: no metadata, no colour profile, no extra chunks. Icons
  are scaled down to at most 512 pixels on the longer side, heroes to 3840; a smaller image is not scaled up.
- SGDB downloads stop after 20 MiB.
- Errors: `assets.invalid_image` (damaged, too large, not an allowed format), `assets.no_image` (the source has no
  image), `assets.unsupported`, `sgdb.no_key`, and the client's own `sgdb.*` codes. Their text never holds a key, a
  URL or a path.

**Cloud HTTP client.** The core's client for the cloud API treats every answer as untrusted input:

- One time limit of 10 s covers each call, the body included, so a server that sends one byte a second cannot hold a
  call open.
- A body is read as a stream and counted. A call stops at 64 KiB (a few answers have a larger cap: 4 MiB for the
  resolve answer and the user game list, 512 KiB for a batch answer). A `Content-Length` over the cap fails before the
  body is read.
- No redirect is followed: a `3xx` is `cloud.bad_response`, so a token and the address never move to another host.
- No system proxy: the desktop talks to the address the user confirmed.
- TLS is rustls with the platform certificate store. Plain `http` is allowed ([ADR 0003]) after the user confirmed the
  warning.
- The bearer token goes in a header marked sensitive, and no error or log line holds it. `Retry-After` is read in
  seconds and capped at 1 hour. The `User-Agent` is `GameplayTimeTracker/<version>`.
- A `401` refreshes the access token once and retries once. A refresh that the server refuses sets `needs_reauth`.

**SteamGridDB client.** The `sgdb` crate talks to SGDB. It has no Tauri dependency, and the cloud proxy uses it too
(M6). Callers use the `SgdbSource` trait, so tests can use a fake, and the desktop can use the cloud proxy or the
user's key through one interface. The client treats every response as untrusted input:

- **Key.** The API key goes only in the `Authorization: Bearer` header, marked sensitive. It is never in a URL, a
  log line, an error message or a `Debug` output. Image downloads do not send it.
- **TLS.** rustls with the platform certificate store (no OpenSSL). The API base URL is a constant,
  `https://www.steamgriddb.com/api/v2/`. Only test builds can set another base URL or use plain HTTP, and then only
  to loopback.
- **Image hosts.** An image URL must use HTTPS, the default port and no user info. Its host must be exactly
  `cdn2.steamgriddb.com` (the CDN that serves the images) or `cdn.steamgriddb.com` (the older CDN name, which serves
  no images and only redirects old-format links to `cdn2`). The client does not trust a URL because the API sent it:
  it checks the URL when it reads a list, before the download, at each redirect and on the final URL. A list item
  with another host is dropped.
- **Redirects.** API calls follow no redirects. A download follows at most 3, each to an allowed host.
- **Caps.** API JSON: 2 MiB. Images: 20 MiB. The client refuses a larger `Content-Length` before it reads the body,
  and it counts the bytes of the stream, so a false length cannot pass the cap.
- **Timeouts.** Connect 10 s, API call 20 s, download 60 s. Each limit covers the whole call, the body included.
- **Filters.** Lists ask for static images with no NSFW, humor or epilepsy flag. Icons are PNG or ICO, heroes PNG,
  JPEG or WebP. The client checks each item again and drops the items that fail. A download must have an allowed
  `Content-Type`, and its first bytes must match an allowed format. The client does not decode the image.
- **Best image.** Icon: square first, then the largest, then PNG before ICO, then the SGDB score. Hero: the aspect
  ratio nearest to 1920×620, then a width of at least 1920 (the smallest such), then the score.
- **Errors** have stable codes: `sgdb.unauthorized`, `sgdb.not_found`, `sgdb.rate_limited` (with `Retry-After`),
  `sgdb.timeout`, `sgdb.network`, `sgdb.too_large`, `sgdb.disallowed_host`, `sgdb.disallowed_scheme`,
  `sgdb.bad_response`, `sgdb.server_error` and `sgdb.invalid_input`. Their text has no key and no URL.
- **Search terms** are trimmed and can be at most 100 characters long, with no control characters. The term is
  sent as one percent-encoded path segment.

## Settings

Settings are typed in Rust. A registry (`REGISTRY` in `crates/desktop-core/src/settings.rs`) declares, for each setting,
its key, scope, type, default value and validation. Values are stored as JSON text.

- **`application_settings`** holds per-machine settings.
- **`user_settings`** holds per-user preferences, for the one local user ([ADR 0008]).

| Key                             | Scope       | Type and range                         | Default      | What it does                                         |
|---------------------------------|-------------|----------------------------------------|--------------|------------------------------------------------------|
| `tracking.poll_interval_ms`     | application | whole number, 500 to 60000             | 2000         | How often the tracker lists the processes            |
| `tracking.heartbeat_interval_s` | application | whole number, 5 to 300                 | 30           | How often a running session's `last_activity_at` is written |
| `tracking.grace_period_ms`      | application | whole number, 0 to 60000               | 4000         | How long no match may be seen before a session ends (two polls at the default interval) |
| `tracking.min_session_s`        | application | whole number, 0 to 600                 | 10           | Sessions shorter than this are dropped ([ADR 0013])  |
| `window.close_to_tray`          | application | boolean                                | `true`       | Closing the window hides it in the tray              |
| `startup.start_minimized`       | application | boolean                                | `false`      | The first window starts hidden in the tray           |
| `startup.launch_on_login`       | application | boolean                                | `false`      | The shell applies it to the OS ([§ Autostart](#autostart)) |
| `data.backup_db_on_exit`        | application | boolean                                | `true`       | A database backup on exit, at most once a day ([§ Export, import and database backup](#export-import-and-database-backup)) |
| `updates.check_on_start`        | application | boolean                                | `true`       | Check GitHub for a new version once at each start ([ADR 0034]) |
| `ui.layout`                     | user        | `horizontal`, `vertical` or `compact`  | `horizontal` | The library layout ([frontend.md § Layouts](frontend.md#layouts-desktop)) |
| `ui.reduced_motion`             | user        | boolean                                | `false`      | Turns animations off ([frontend.md § Theming](frontend.md#theming)) |
| `assets.prefer_sgdb`            | user        | boolean                                | `true`       | New games get SteamGridDB images first ([§ Assets](#assets-icons-and-hero-images)) |
| `stats.week_start`              | user        | `monday`, `saturday` or `sunday`       | `monday`     | The first day of a week on the stats page            |

`settings_set` refuses a key that is not in the registry (`settings.unknown_key`) and a value of the wrong type or
outside its range (`settings.invalid_value`). A stored value that no longer validates reads as the default, and a row
for a key that this version does not know stays untouched, so a downgrade loses nothing.

The core also keeps a little internal state in `application_settings`, under keys that are not in the registry:
`legacy.imported_at` and `legacy.offer_dismissed_at` ([legacy-import.md](../legacy-import.md#detection)), and
`backups.root_dir`, the backups root that the user chose ([ADR 0030]). `settings_get_all` does not return them,
`settings_set` refuses them as unknown keys, and the export leaves them out. `backups.root_dir` is a path on one
machine, so it is not a setting: only `backups_root_change_via_picker` writes it, after a native pick, and
`backups_root_get` reads it.

Secrets never go into either table. The `secrets` module of the core keeps them, one named entry per secret: the
SGDB API key (`sgdb_api_key`) and, from M6, the cloud refresh token of each account (`cloud_refresh.<cloud_account_id>`,
[ADR 0044]). It is Tauri-free, and the credential store sits behind a trait, so tests use an in-memory store and never
touch the real one. The refresh token follows the same store and fallback file rules as the key, and the UI shows the
same warning when it is in the file. The access token is never stored: it stays in memory. No IPC command returns
either token.

- **OS credential store.** Through the `keyring` crate (its `v1` mode, pure Rust: no OpenSSL, no `libdbus`): the
  Windows Credential Manager, or the Secret Service on Linux, service `GameplayTimeTracker`, one entry per name.
- **Fallback file, Linux only.** `secrets.json` next to the database, for systems without a Secret Service provider.
  The UI shows a warning while a key is in it. Windows never uses a file: if the Credential Manager cannot be opened,
  saving fails with `secrets.unavailable`.

The fallback is used for a save only when the credential store cannot be opened at all (no session bus, or no Secret
Service on it). The `keyring` crate opens the store once per run, so the answer stays the same until the app
restarts. A store that answers with an error (locked, a dismissed unlock prompt) gives `secrets.store_failed`; it is
never a reason to write the file. The file is also where the choice is recorded: while it holds an entry, reads of
that entry come from the file, never from the store. Saving the key again puts it into the store if one answers, then
removes it from the file. Removing a key deletes it from both.

```mermaid
flowchart TD
  read[Read a secret] --> inFile{Entry in the file?}
  inFile -- yes --> fromFile[Use the file]
  inFile -- no --> fromStore[Ask the credential store]
  save[Save a secret] --> opens{Store can be opened?}
  opens -- yes --> toStore[Write to the store, then remove from the file]
  opens -- "no, Linux" --> toFile[Write the 0600 file]
  opens -- "no, Windows" --> unavailable[secrets.unavailable]
```

The file is written atomically, and is never wider than `0600`:

- Each write creates a temporary file in the same folder with one `open` call: `O_CREAT | O_EXCL | O_NOFOLLOW |
  O_CLOEXEC` and mode `0600`. Running `chmod` after creating the file would leave a short window in which other users
  could read it, so nothing runs `chmod`. `O_EXCL` also refuses a name that exists, a planted symlink too.
- The core writes the temporary file, `fsync`s it, renames it over `secrets.json` and `fsync`s the folder. A reader
  sees the old file or the new one. The rename replaces a symlink at `secrets.json`; it never writes through one.
- Reads open the file with `O_NOFOLLOW` and check it on the open descriptor. The core **refuses** (does not repair)
  a file that is a symlink, is not a regular file, belongs to another user, or has any group or other permission
  bit, and also a damaged file. The error is `secrets.file_rejected`. A file that others could read may have leaked
  the key, so the user removes the key and saves it again, ideally a new one. Saving replaces a refused file, and
  removing deletes it.

The key type never prints: its `Debug` shows `<redacted>`, it has no `Display` and no `Serialize`, and its memory is
zeroed when it is dropped. The key is never logged, and no error message holds it. The UI sends a key once, with
`secrets_sgdb_key_set`, and never gets it back: `secrets_sgdb_key_status` returns only `{ set, storage }`, where
`storage` is `keyring`, `file` or `null`. Tauri's `tracing` feature, which records IPC request bodies, stays off; a
test checks the lock file. A key the user enters is trimmed and must be 1 to 128 ASCII letters and digits
(SteamGridDB keys have 32 hex characters); anything else is `validation.invalid`. The asset pipeline reads the key
with `core.secrets().sgdb_api_key()`.

v2's "Saving Frequency" setting is gone. Every change is written to the database when it happens.

## Themes

A theme profile is a versioned JSON document in `theme_profile.settings`. This example is the built-in `Dark` theme,
abridged (`packages/ui/src/theme/builtin/dark.json` has every token):

```jsonc
{
  "version": 1,
  "colors": {
    "background": "#1E2030",
    "cardStart": "#414769",
    "cardEnd": "#2E324A",
    "text": "#DAE4FF",
    "textMuted": "#B0B8D9",
    "progressStart": "#89ACF2",
    "progressEnd": "#B7BDF8",
    "running": "#C3E88D",
    "button": "#3BC9E3",
    "buttonPositive": "#90EE90",
    "buttonNegative": "#ED0C0C",
    "footer": "#2C6893",
    "footerText": "#DAE4FF",
    "shadow": "#151515"
    // …one entry per themable surface; `tokens.ts` is the full list
  },
  "shape": { "radiusSmall": 4, "radiusMedium": 8, "radiusLarge": 14 },
  "effects": { "shadows": true, "shadowStrength": 0.35, "gradients": true, "blur": false },
  "motion": { "enabled": true, "durationScale": 1.0 }
}
```

- The core validates the document against the current version and migrates older versions forward (only version 1
  exists). Unknown keys are dropped, and missing keys take the built-in default. The core checks every document before
  it stores one, and again when it reads one, so a row edited by hand never reaches the UI unchecked. The UI engine
  normalises what it receives once more.
- **Token list.** The core reads the token list from `packages/ui/src/theme/tokens.json`, which a test generates from
  `tokens.ts` ([ADR 0021]).
- **Built-in default.** A missing or invalid value comes from the built-in theme with the same `color-scheme` as the
  document: `Light` when the document's background is light, `Dark` otherwise (see **Color scheme** below). If the
  background itself is missing or invalid, the document is dark and takes `Dark`'s values.
- **Value validation.** The core also checks each value, not only each key:
  - colors must match `#RGB`, `#RRGGBB` or `#RRGGBBAA`
  - numbers must be inside their range
  - booleans must be booleans

  A value that fails takes the built-in default. Values become CSS custom properties. A free-form string such as
  `red; background: url(https://…)` could load remote content or style things it should not. Theme files and
  documents can be at most 256 KiB. A document over the limit, text that is not JSON, a root that is not an object,
  and an unknown version are refused with `validation.invalid` (field `document`); every other problem is repaired
  and listed as an issue (the import shows them; a file full of unknown keys reports at most 20 of them).
- **Built-in themes** ([ADR 0017]). `Dark` (v2's dark theme, with two colors changed to meet AA) and `Light` are
  seeded and read-only. They are re-seeded on every start, so an upgrade rewrites them, and each has a fixed UUID.
  Changing or deleting one fails with `theme.read_only`. To change one, the user duplicates it. Both documents live
  in `packages/ui/src/theme/builtin/` (`dark.json`, `light.json`). The UI imports them, and the core embeds them with
  `include_str!`, so both sides read one source. A row marked built-in that no longer is one becomes a custom theme.
- **Theme names** are checked like game names: trimmed, 1 to 100 characters, no control characters, bidi controls or
  line separators. They are unique per user without regard to case (`theme.conflict`, with the clashing theme's
  id). `Dark` and `Light` are taken by the built-in themes. A copy without a name is called `<name> (copy)`, with a
  number when that is taken. A user has at most 500 custom themes.
- **Active theme.** `local_users.active_theme_profile_id` selects the active theme. `themes_active` returns the mode
  (`system` or `pinned`), the pinned id or `null`, the resolved theme's id, name, color scheme and validated document.
  The UI turns the document into CSS custom properties ([frontend.md § Theming](frontend.md#theming)), and applies it
  again on `theme-changed` and `core-resync`. Deleting the pinned theme returns to System mode.
- **System mode.** `NULL` means System: the app shows `Dark` or `Light`, whichever matches the OS setting, and
  switches live when the OS setting changes. A new install starts in System mode. Picking a theme pins it, and the
  **System** entry in the theme picker sets the value back to `NULL`. The shell reads the OS setting from Tauri's
  window `theme()` and `ThemeChanged` event, not from the webview, and shows `Dark` when the OS setting is unknown.
  The core keeps the OS setting in memory only; the shell reports it on every start.
  - While a theme is pinned, the native window theme is forced, and `theme()` then reports the forced value. The
    shell therefore reads the OS setting again each time System mode starts.
  - On Linux, Tauri reads the setting from the XDG desktop portal. Without a portal it reports `light`, which the
    shell cannot tell from a real `light`.
- **Color scheme.** A theme is light when its background has a relative luminance above 0.179 (black text then has
  more contrast on it than white text), and dark otherwise. The theme engine sets `color-scheme` on `:root` to match,
  so native controls follow the theme. The shell sets the native window theme to the same value (in System mode it
  sets none), and the window's background color follows the theme (see **Window start**).
- **Window start.** The shell creates the main window hidden (`"create": false` in `tauri.conf.json`), reads the OS
  setting from it, gives it the active theme's background color and native theme, and then shows it (or keeps it
  hidden with `startup.start_minimized`). A light theme therefore never opens with a dark frame.

```mermaid
sequenceDiagram
    participant OS
    participant Shell
    participant Core
    participant UI
    Shell->>Shell: create the main window, hidden
    Shell->>OS: window theme()
    OS-->>Shell: light or dark
    Shell->>Core: set_os_scheme
    Shell->>Core: active()
    Core-->>Shell: mode, color scheme, document
    Shell->>Shell: background color, native theme (none in System mode), show
    UI->>Core: themes_active
    Core-->>UI: the resolved document
    OS-->>Shell: ThemeChanged
    Shell->>Core: set_os_scheme
    Core-->>Shell: theme-changed (System mode only)
    Core-->>UI: theme-changed
    UI->>Core: themes_active
```

- The user can export a theme to a `.gtt-theme.json` file and import it. Theme files contain no secrets and no paths.
  - An exported file is the validated document plus a top-level `name`. The validator accepts `name` as metadata and
    drops it from the document.
  - The import reads at most 256 KiB + 1 bytes and refuses anything that is not a regular file. It names the theme
    from the file's `name`, else from the file name without `.gtt-theme.json`, else "Imported theme", and adds a
    number when the name is taken. It always creates a custom theme.
  - Both run in the core (`Themes::import_file`, `Themes::export_document`). The shell opens the native pickers for
    them ([ADR 0014]): the page sends no path, no file name and no filter, and learns no path.
    - `themes_import_via_picker` opens an open dialog from Rust, with the filters `*.gtt-theme.json` and `*.json`,
      and passes the chosen path to `import_file`. It returns the new theme and the list of values the validator
      repaired (`{ profile, issues }`), or `null` when the user cancels.
    - `themes_export_via_picker(id)` first reads the theme (`theme.not_found` comes before any dialog), then opens a
      save dialog from Rust. The file name it offers is the theme's name made safe for file systems, plus
      `.gtt-theme.json`: characters that Windows refuses, control and invisible characters become `_`, leading and
      trailing dots and spaces go, a Windows device name (`CON`, `NUL`, `COM1` …) gets a `_` in front, and the name
      is cut to 200 bytes. After the pick, the shell takes the text from `export_document` and writes it to a new
      file in the same folder, flushes it, and renames it over the chosen path, so a failure leaves no partial
      file and keeps an existing file whole. It returns `true` when the file is written, and `false` when the user
      cancels.
    - Both commands share the one-picker-at-a-time guard of the game picker. A call while a picker is open returns
      `null` (`false` for the export) without a second dialog. The chosen path goes to the `debug` log at most.

```mermaid
sequenceDiagram
    participant UI as Page
    participant Shell
    participant Dialog as Native dialog
    participant Core
    UI->>Shell: themes_export_via_picker(id)
    Shell->>Core: get(id)
    Core-->>Shell: the theme's name
    Shell->>Dialog: save dialog, offered name from the theme name
    Dialog-->>Shell: path, or cancelled
    Shell->>Core: export_document(id)
    Core-->>Shell: text of the file
    Shell->>Shell: write a temporary file, flush, rename to the path
    Shell-->>UI: true (false when cancelled)
```

### Theme editor

The theme editor is the **Appearance** section of the settings page. It has no theme logic of its own: the core
decides what is valid, and the editor shows what the core stored.

- **Theme picker.** One list with a **System** entry (follows the OS; it sets the active theme to `null`) and every
  theme of `themes_list`, built-in themes marked. The pinned theme is checked and marked "In use"; in System mode the
  System entry says which theme it shows now. Picking an entry calls `themes_set_active`; the list shows the core's
  answer, so a refused choice leaves it as it was.
- **Actions.** **Duplicate** and **Export…** are on every theme. Duplicate is the way to change a built-in theme: the
  copy is a custom theme. **Edit**, **Rename** and **Delete** are on custom themes only; built-in themes show none
  of them. Delete asks for a confirmation in the page, and says so when the theme is the pinned one (the core then
  returns to System mode). **Import…** is below the list. Errors show inline next to the action (`theme.conflict` for
  a name that is taken, `theme.read_only`, `theme.not_found`), and a finished import or export says what it did. An
  import also lists the first five values that the validator repaired.
- **Controls from the token list.** The editor walks `TOKENS` and `TOKEN_GROUPS` from `@gtt/ui/theme`. It has one
  control for every token, in the order of the groups, with the token's `label`, and it holds no list of tokens of
  its own, so a token that is added to `tokens.ts` can be edited with no other change. The control follows the
  token's kind:
  - `color`: a text field for `#RGB`, `#RRGGBB` or `#RRGGBBAA`, and a color picker. The text is the value:
    `<input type="color">` has no alpha channel, so the picker changes the red, green and blue digits and keeps the
    alpha digits of the text. Text that is not a color shows an inline error and is neither saved nor applied.
  - `px` and `number`: a range input inside the token's `min`, `max` and `step`, with its value beside it.
  - `boolean`: a checkbox (shadows, gradients, blur, animations).
- **Live apply and saving.** Every edit changes one value of a draft, which is a complete theme. The page shows the
  draft at once: the editor hands it to the theme engine (`applyTheme`, through `setThemePreview` in
  `apps/desktop/src/theme.ts`), so the preview follows `ui.reduced_motion`, the OS setting `prefers-reduced-motion`
  and the theme's own `motion.enabled`, like any theme. The draft is saved with `themes_update` 300 ms after the last
  edit. Saves do not overlap: an edit during a save is sent when the save returns. The core validates the document
  and returns the stored one; if that differs from the draft, the editor shows the stored values, unless the user has
  edited again meanwhile. A failed save shows inline, keeps the draft on the page, and is tried again at the next
  edit or at **Done**.
- **What the page shows while the editor is open.** The page shows the draft, whichever theme is active. Editing an
  inactive theme therefore previews it, and an event that reloads the active theme (`theme-changed`,
  `core-resync`) does not replace the preview. **Done** saves what waits and closes the editor, and leaving the
  settings page does the same: the active theme shows again. **Revert changes** puts the document back as it was when
  the editor opened, and saves it.
- **Contrast warnings.** The editor checks the draft against every pair in `CONTRAST_PAIRS` (`checkContrast`) and
  lists each pair that fails, with the two colors, the ratio and the minimum (4.5 to 1 for text, 3 to 1 for marks
  such as the focus ring and progress bars). The list updates with every edit. It is a warning: it never blocks a
  save.

```mermaid
sequenceDiagram
    participant User
    participant Editor
    participant Engine as Theme engine
    participant Core
    User->>Editor: change a value
    Editor->>Editor: change the draft, check the contrast pairs
    Editor->>Engine: setThemePreview(draft), applied with applyTheme
    Note over Editor: wait 300 ms after the last edit
    Editor->>Core: themes_update(id, { document: draft })
    Core-->>Editor: the stored theme
    Editor->>Editor: show the stored values if they differ
    User->>Editor: Done
    Editor->>Core: themes_update, if an edit is not saved
    Editor->>Engine: setThemePreview(null), the active theme shows again
```

## Local save backups

Snapshots are content-addressed ([ADR 0006]). The rules are in [ADR 0028] (config, snapshots, restore),
[ADR 0029] (retention and garbage collection) and [ADR 0030] (the backups root). Schema:
[desktop-schema.md](../data/desktop-schema.md).

Blobs live in `<backups-root>/blobs/<aa>/<sha256>`, where `<aa>` is the first two hex digits of the hash: one file
per unique content. The default root is `<data>/backups/`.

### The config

- A game has zero or one `game_backup_config`. The save path comes only from a native folder picker
  (`backups_config_set_save_path_via_picker`) or from an import, after the import review ([ADR 0031]). A picked folder
  that is a link (on Windows a name-surrogate reparse point: a symbolic link or a junction) is refused.
- **The save path check** runs on every save path, picked or imported, before every snapshot and before every
  restore. It refuses
  a file-system or drive root; the home folder and every folder that contains it; a well-known user folder itself
  (Documents, Desktop, Downloads, `AppData\Roaming`, `~/.config`, `~/.local/share`, …); an OS folder and everything
  in it (`C:\Windows`, `/usr`, `/etc`, `/var`, …, but never a folder inside the home folder); a shared top-level
  folder itself (`Program Files`, `ProgramData`, `/opt`, `/mnt`, …); a Wine prefix's `drive_c` and its user folders;
  and GTT's data folder or the backups root, or a folder inside or around them. The error is
  `backups.save_path_rejected` with a reason code. [ADR 0028] has the full lists.
  - **Text and resolved form.** A link in a parent can make a harmless name the home folder
    (`<home>/.wine/dosdevices/z:/<home>`). So the full check runs on the text and, when the folder exists, on its
    resolved form (`canonicalize`, every link resolved, the `\\?\` prefix taken away), against the known folders,
    the data folder and the backups root resolved in the same way. At the picker, before a snapshot and before a
    restore the folder exists; an imported path that does not exist (yet) is checked as text only.
  - **Windows names.** With the Windows rules, a segment that ends in a dot or a space (`Documents.` is
    `Documents`, `C:\ ` is the drive root) and a segment that looks like an 8.3 short name (`~` and a digit in a
    base of at most 8 characters, an extension of at most 3: `DOCUME~1`) make the path invalid: Windows reads them
    as other names. The picker refuses such a path as `validation.invalid`, an import drops its config as
    `invalid_path`, and a snapshot or a restore stops with `backups.unsafe_path`. The same rule refuses such a new
    backups root (`invalid_path`).
- `backups_config_update` sets the include and exclude globs (at most 32 each, relative, `/`-separated), the auto
  trigger, the minimum session length (0 to 1440 minutes, default 60) and the retention policies.
- **A stricter retention asks first.** Without a dialog, a script in the page could set both policies to "keep the
  newest 1" and make a snapshot, and retention and GC would delete the game's history at once. So a change that lets
  a policy delete a snapshot that the current policy keeps needs a native confirmation, like a snapshot delete: a
  limit added where there was none (but not a second limit that `or` joins to the first), a lower count or day
  limit, the rule changed from `or` to `and` while both limits are set, or one of two limits taken away under `or`.
  One pure, tested function decides it over the old and the new policy. The dialog names each policy that changes,
  before and after, and how many of the game's snapshots the new policies delete that the old ones keep (from the
  pure retention function); when that is none, it says that the new settings delete more snapshots over time. Only
  **Change** applies it; any other answer, or a busy dialog slot, returns `declined` and changes nothing. When the
  policies change in the database while the dialog is open, the update changes nothing either. Other changes, and
  retention changes that keep as much or more, need no dialog. The page keeps the values that the user typed after a
  `declined`. An import is not affected: its review is its confirmation.

### Creating a snapshot

Snapshot creation, restore, garbage collection and a root move take one lock for each backups root. GC then never
deletes a blob that a snapshot in progress has just decided to reuse.

1. Check the save folder: it exists and is not a link, and the full save path check passes on its stored text and
   on its resolved form (`backups.save_path_rejected` otherwise).
2. Walk it without following links, and keep the files in the scope of the globs. Links, special files, paths that
   fail the path rules (possible on Linux), paths that differ only in case, and unreadable files are skipped,
   counted and listed. More than 100 000 files, or no file at all, stops the snapshot. On Unix each folder and file is
   opened with `openat` and `O_NOFOLLOW` from its parent's descriptor. On Windows each one is opened by a path built
   from its checked parent, with `FILE_FLAG_OPEN_REPARSE_POINT`, and refused when it is a link (a name-surrogate
   reparse point); the folder handles are held without `FILE_SHARE_DELETE`, so no folder of the chain can be swapped
   for a junction meanwhile. A file named as a folder of another path (`a` and `A/b`) is a case clash too, because
   Windows cannot hold both. A file whose name ends in `.gtt-restore.tmp` (the leftover of a restore that crashed) is
   skipped silently: not stored, not counted, not listed.

   The path rules of the desktop are a little stricter than [cloud.md § Snapshots](cloud.md#snapshots): they also
   refuse the characters `< > " | ? *` and the device names `COM0` and `LPT0`, which Microsoft lists as reserved.
   Windows cannot store such a name, so a snapshot made on Linux would otherwise fail half way when it is restored
   on Windows. The walk skips such files as `invalid_path`.
3. For each file, reuse the hash of the game's newest snapshot if `(relative_path, size, mtime)` is unchanged.
   Otherwise, stream the file through SHA-256.
4. Copy each unknown blob to a `.tmp` file in `blobs/<aa>/`, hash it as it is copied, `fsync` it, then rename it to its
   final name. The root is opened by its path (it may be a link: the user chose it); `blobs/` and each `<aa>/` are
   opened and created from their parent's handle, never through a link, and the `.tmp` file is created and renamed
   in its folder's handle. A blob is never visible half-written. A file that changes during the copy is read once more, then the
   snapshot fails with `backups.file_changed`.
5. In one transaction, insert the new `backup_blob` rows, the `backup_snapshot` row and its `backup_snapshot_file`
   rows.

An auto snapshot identical to the game's newest snapshot is not created. Hashing and copying run on at most 4 worker
threads at low I/O priority. A large save folder backed up after a session then does not slow down the UI, or a game
that the user starts next. Progress goes out as `backup-progress`, and every change of the list as `backups-changed`.

### Triggers

| Trigger       | When                                                                                                                      |
|---------------|---------------------------------------------------------------------------------------------------------------------------|
| `auto`        | On `session-ended`, if `game_backup_config.auto_enabled` is set and the session is at least `min_session_minutes` long. |
| `manual`      | When the user asks, at any time (`backups_snapshot_create`).                                                              |
| `pre_restore` | Always, before a restore writes, when the save folder has files, so a restore can be undone.                              |

The auto trigger listens from the start of the core to its shutdown. The shutdown stops it first: the sessions that
the quit ends get no auto snapshot (the game may still run), and a snapshot that runs stops before its next file
without writing a row. `cloud_restore` comes with cloud save sync. Deleting a snapshot by hand asks in a native dialog, because a script in
the page could otherwise delete every backup.

### Restore

`backups_restore(snapshot_id, exact)`:

```mermaid
flowchart TD
  start["backups_restore"] --> running{"Game running?"}
  running -- yes --> refuse["backups.game_running"]
  running -- no --> plan["Take the root lock, build the plan"]
  plan --> dialog["Native dialog: game, snapshot time and trigger, save folder and its resolved form,<br/>file counts, the files an exact restore deletes"]
  dialog -- "not the approve button" --> declined["declined"]
  dialog -- "Restore, or Restore and delete" --> same{"Held folder still at the checked path?"}
  same -- no --> unsafe["backups.unsafe_path"]
  same -- yes --> pre["pre_restore snapshot"]
  pre --> paths["Check every relative path again"]
  paths --> write["Each file: open its folders from the parent without following links,<br/>write .gtt-restore.tmp, verify the hash, fsync, rename"]
  write --> exact{"Exact restore?"}
  exact -- yes --> delete["Delete files in the glob scope that are not in the snapshot; never links, never folders"]
  exact -- no --> done["restored, with a summary"]
  delete --> done
```

1. Refuse while the game is running (`backups.game_running`), and refuse a game with no config.
2. Ask in a native dialog from Rust. The page's `backups_restore_preview` only explains the choice; the dialog decides.
   When the save folder's resolved form is not the stored path (a link in it), the dialog names the resolved folder
   too.
3. Check that the save folder that the plan holds open still resolves to the checked path, then make the
   `pre_restore` snapshot.
4. Validate every `relative_path` before any write: no `..`, no absolute paths, no drive prefixes, and the character
   rules of the server ([cloud.md § Snapshots](cloud.md#snapshots)): no `:`, no Windows device names, and no segment
   that ends in a dot or a space; and the desktop's stricter rules: no `< > " | ? *`, no `COM0` or `LPT0`.
5. Create and open directories one component at a time, from the handle of the parent, without following symlinks,
   junctions or other reparse points. If any existing component is one, stop the restore (`backups.unsafe_path`).
   Checking the resolved path string alone is not enough, because a symlink inside the save folder can point outside
   it.
6. Write each file to `<name>.gtt-restore.tmp`, verify its hash, `fsync` it, then rename it into place.
7. An exact restore deletes the files in the glob scope that are not in the snapshot. It never deletes a link or a
   folder.

A restore that fails half way stops, and its error names the pre-restore snapshot that holds the files as they were
(`pre_restore_snapshot_id` in the details).

Details of the implementation:

- The restore checks every stored `relative_path` and hash already when it builds the plan, so a bad row stops it
  before the dialog. It checks them again after the pre-restore snapshot.
- For every restore, exact or not, the full save path check runs on the stored path and on the resolved form of the
  save folder; the resolved form is compared with the known folders in their resolved form too.
- **The plan keeps the save folder open.** Before the dialog, the plan opens the save folder (or, when it is
  missing, its parent) without following a final link, and checks that the handle resolves to the checked path.
  After the approval, every write goes through that same handle. Before the `pre_restore` snapshot and again before
  the first write, the handle's real path (`/proc/self/fd/<n>` on Linux, `GetFinalPathNameByHandleW` on Windows,
  `canonicalize` elsewhere) must still be the checked path: a parent renamed or swapped for a link while the dialog
  was open stops the restore (`backups.unsafe_path`) before anything is written. On Windows the children are then
  opened from that real path, so a link in the stored path that changes later cannot redirect them.
- **A missing save folder** is created, but only its last component, from the handle of its parent. Its parent must
  exist, and is opened without following a final link (a link there stops the restore with `backups.unsafe_path`).
  A missing parent is `backups.save_path_missing`.
- On Unix, folders are created with `mkdirat` and opened with `openat(O_NOFOLLOW | O_DIRECTORY)` from the parent's
  descriptor; files are created with `openat(O_CREAT | O_EXCL | O_NOFOLLOW)` and renamed with `renameat` in the same
  folder. On Windows, a folder is created by its full path, built from its checked parent, whose handle is held
  without `FILE_SHARE_DELETE`; it is then opened with `FILE_FLAG_OPEN_REPARSE_POINT` and refused when it is a link
  (a name-surrogate reparse point). Files are created with `CREATE_NEW` and `FILE_FLAG_OPEN_REPARSE_POINT`, and renamed with `MoveFileExW`.
- A `<name>.gtt-restore.tmp` left by a crash is removed first when it is a regular file. When it is a link or anything
  else, the restore stops with `backups.unsafe_path`. A `<name>` that is a folder or a special file stops it too.
- An exact restore deletes a file through the handle of its folder, after it reads its type again without following
  it (`fstatat(AT_SYMLINK_NOFOLLOW)` and `unlinkat` on Unix; on Windows the file is opened with
  `FILE_FLAG_OPEN_REPARSE_POINT`, checked on the handle and deleted through it). A file that became a link is left in
  place and listed. It deletes only files that the pre-restore snapshot holds: a file that snapshot could not read is
  kept and listed (`not_deleted`), because nothing could bring it back.
- While the restore holds the root lock, from before the dialog to its end, the launcher refuses to start the game
  (`launcher.restore_running`).

### Retention

Each game has two retention policies ([ADR 0029]):

- one for **auto** snapshots
- one for **manual** snapshots, which also covers `pre_restore` (and later `cloud_restore`) snapshots

A policy has two optional limits (newest N: 1 to 1000; newer than X days: 1 to 3650) and a rule that joins them. The
UI shows it as one sentence:

> Keep the newest **[N]** snapshots **[and | or]** snapshots newer than **[X]** days.

| Rule  | A snapshot is kept when…                         | Effect                    |
|-------|--------------------------------------------------|---------------------------|
| `or`  | it is among the newest N, **or** newer than X days | Keeps more (the default) |
| `and` | it is among the newest N **and** newer than X days | Keeps less               |

- If only one limit is set, the rule has no effect. If neither is set, nothing is deleted automatically.
- Defaults: auto keeps snapshots newer than 30 days. Manual has no limits, so manual snapshots are kept until the user
  deletes them.
- The newest snapshot of a game is never deleted by retention, whatever the policy says.
- The policies run after each new snapshot (for that game) and in a daily job (about 10 minutes after start, then
  every 24 hours). The decision is a pure function. The daily job covers soft-deleted games too. A game without a
  config (after `backups_config_clear`) has no policies, so retention deletes none of its snapshots. A `pre_restore`
  snapshot runs no retention at once: the restore may still read the blobs of the snapshot it restores, so it
  leaves retention to its own end or to the daily job.
- Blobs that no snapshot references are garbage-collected afterwards, under the backups-root lock (see
  [Creating a snapshot](#creating-a-snapshot)). The daily run also deletes old `.tmp` files and blob files without a
  row. GC works through folder handles: `blobs/` from the root's handle, each `<aa>/` from the handle of `blobs/`,
  and each file is deleted through its folder's handle after its type is read again there. A folder swapped for a
  link is never entered.

### The backups root

The root is internal state, not a setting ([ADR 0030]). `backups_root_change_via_picker` opens a native folder
picker, checks the folder (not a link, an empty or absent `blobs/`, not inside the old root or GTT's data, not near a
save path), asks in a native dialog with the size, and copies every blob to the new root under the lock. Only then
does it write the new root, and it deletes the old blobs last. The copy, its undo after a failure and the delete of
the old blobs all work through folder handles, as GC does: a `<aa>/` folder swapped for a link is never entered. A failure before that write deletes the copies and
keeps the old root (`backups.move_failed`, with a reason such as `blob_corrupt` when a blob of the old store is
damaged). A refused folder is `backups.root_rejected` with a reason: `invalid_path`, `not_folder`, `link`, `root`,
`system_folder`, `blobs_not_empty`, `current_root`, `gtt_data` or `save_path`. The command returns `null` (cancelled),
`{ outcome: "declined" }` or `{ outcome: "moved", root, left_behind }`; it sends `backup-progress` (operation `move`)
and no other event. A chosen root that is missing (an unplugged drive) makes snapshots and
restores fail with `backups.root_unavailable`; the core creates nothing in its place.

### Native dialogs

Four operations ask in a native dialog from Rust. The core writes the text, with every path escaped and, when the
dialog names a game, the game's name on the last line. Only the approve button approves. **Cancel**, closing the
dialog and a busy dialog slot all decline.

| Operation                        | Title                  | Approve button                                 |
|----------------------------------|------------------------|------------------------------------------------|
| `backups_restore`                | Restore this snapshot? | **Restore**, or **Restore and delete** (exact) |
| `backups_snapshot_delete`        | Delete this snapshot?  | **Delete**                                     |
| `backups_config_update`          | Keep fewer snapshots?  | **Change**                                     |
| `backups_root_change_via_picker` | Move the save backups? | **Move**                                       |

The restore dialog shows the time and trigger of the snapshot, the save folder (and its resolved form, when it
differs), the number and size of the files to write, and for an exact restore the files to delete (at most 15 named,
then "and N more"). The root move dialog shows the number and size of the blobs, and the old and the new folder.

### Errors

The save backup commands fail with these codes. The message is fixed text and never holds a path. The page words
each code itself ([frontend.md § Game page](frontend.md#game-page-desktop)).

| Code                          | Meaning                                                                          |
|-------------------------------|----------------------------------------------------------------------------------|
| `backups.no_config`           | The game has no backup config                                                    |
| `backups.save_path_missing`   | The save folder does not exist, or is no folder                                  |
| `backups.save_path_rejected`  | The save path check refused the folder; `reason` names the rule                  |
| `backups.unsafe_path`         | A link or an unsafe path where none may be, or a stored path that breaks the rules |
| `backups.too_many_files`      | The save folder has more than 100 000 files                                      |
| `backups.nothing_to_back_up`  | No file of the save folder is in the scope of the globs                          |
| `backups.file_changed`        | A file changed twice while it was copied                                         |
| `backups.blob_corrupt`        | A blob does not match its hash                                                   |
| `backups.game_running`        | The game runs, so its saves cannot be restored                                   |
| `backups.busy`                | The same operation waits or runs already (for the same game, or the root move)   |
| `backups.root_unavailable`    | The backups root that the user chose is missing                                  |
| `backups.write_failed`        | A file could not be written                                                      |
| `backups.snapshot_not_found`  | The snapshot does not exist                                                      |
| `backups.root_rejected`       | The folder for a new root failed a check; `reason` names it                      |
| `backups.move_failed`         | The move failed and the old root stays; `reason` is `blob_corrupt`, `database`, `write_failed` or `stopped` |

A bad value in `backups_config_update` or a picked save folder that is no valid path is `validation.invalid`, with the
field in the details.

The cloud commands fail with `cloud.<name>` codes ([ADR 0044]), with fixed text that holds no token and no address.
`details` holds what is named below:

| Code                       | Meaning                                                                              |
|----------------------------|--------------------------------------------------------------------------------------|
| `cloud.url_invalid`        | The text is no address that the desktop accepts (scheme, user info, query, fragment, path, length) |
| `cloud.https_required`     | **Change address** takes only an `https` address                                     |
| `cloud.scheme_downgrade`   | The account was paired over `https`; the same host over `http` is refused            |
| `cloud.unreachable`        | No answer: DNS, TCP, TLS or a timeout                                                |
| `cloud.bad_response`       | Not the GTT API: a redirect, a body that is too large or not the expected JSON       |
| `cloud.server_error`       | An error code that the call does not expect; `details` hold `status` and the server's `code` |
| `cloud.server_too_old`, `cloud.server_too_new` | `api_version` is not 1                                       |
| `cloud.desktop_too_old`    | The server needs a newer desktop (`min_desktop_version`)                             |
| `cloud.server_not_set_up`  | The server has no admin yet; `details` hold `registration_mode`                      |
| `cloud.pairing_timeout`    | Nobody finished the pairing in the browser within 10 minutes                         |
| `cloud.pairing_failed`     | The server refused the code, or the loopback listener gave up                        |
| `cloud.open_failed`        | The system could not open the browser                                                |
| `cloud.account_exists`     | One account exists; **Forget server** first (M6 allows one)                          |
| `cloud.no_account`         | There is no cloud account                                                            |
| `cloud.account_active`     | **Forget server** needs a disconnected or `needs_reauth` account                     |
| `cloud.not_connected`      | The account is not `active` for this call                                            |
| `cloud.needs_reauth`       | The server refused the stored token: pair again                                      |
| `cloud.no_pending_pairing` | `cloud_connect_replace` with no pairing that waits for the answer                    |
| `cloud.user_game_not_found` | The server has no such user game of this user                                       |
| `cloud.sgdb_unknown`       | SGDB does not know the ID (`games.sgdb_unknown`)                                     |
| `cloud.offset_out_of_range` | The imported playtime is out of range (`games.offset_out_of_range`)                 |
| `cloud.rate_limited`       | `429` or `503`; `details` hold `retry_after_secs` when the server sent it            |

`game.conflict` (an SGDB ID that another local game has, naming that game) and `game.not_deleted` also come from the
cloud and deleted-games commands.

### Deleted games

Deleting a game keeps its sessions, its config and its snapshots. A replace import keeps every game that has snapshots
as a soft-deleted game, with its config and snapshots ([ADR 0028]). Settings → Data lists them under **Deleted games**
([ADR 0050]):

- **The list** (`games_list_deleted`): each soft-deleted game with its session count, total time and snapshot count.
- **Restore** (`games_restore(id)`) undeletes the game. Matchers and launch configs that a replace import removed stay
  gone, and the game page shows its "no matcher" note. A conflict with an active game (the same `sgdb_id`, or the same
  launch `target_key`) is refused with `game.conflict`, which names the other game. With a cloud account that is
  `active` or `needs_reauth`, the restore writes `game.resolve` to the outbox. The game's snapshots are reachable from
  its page as usual.
- **Purge** (`games_purge_via_dialog(id)`) asks in a native dialog, in the shared slot, that names the game, its
  session count and its snapshot count; the approve button is **Purge**. Then one transaction deletes the snapshots'
  rows, the sessions, the launch and backup configs, the matchers and the game. When a cloud account exists, the same
  transaction writes a `session.delete` tombstone for each session and removes the game's `game_cloud_mapping`.
  Afterwards the game's images folder is removed, and blob garbage collection reclaims the blobs that no snapshot
  references ([ADR 0029]). Only a soft-deleted game can be purged (`game.not_deleted`). A busy slot, **Cancel** or a
  closed dialog returns `declined` and changes nothing.

## Export, import and database backup

The format, the limits and the merge and replace rules are in [ADR 0024], with version 2 and the import review in
[ADR 0031]; the database backup is in [ADR 0026]. Both
imports, the JSON import and the v2 import ([§ Legacy import](#legacy-import)), follow one order. Rust opens every
picker and every dialog, and the page sends no path:

```mermaid
sequenceDiagram
    participant Page
    participant Shell
    participant Core
    participant User
    Page->>Shell: import command (the JSON import sends its mode)
    Shell->>User: native picker
    User-->>Shell: the file or folder
    Shell->>Core: the picked path
    Core->>Core: read it and check it (size, type, format, every value)
    Core-->>Shell: the text of the review
    Shell->>User: native review: counts, programs, addresses, save folders
    User-->>Shell: approve, or anything else
    Shell-->>Core: approved or declined
    Core->>Core: pre-import database backup, stop if it fails
    Core->>Core: plan again and write, in one transaction
    Core-->>Page: games-changed, settings-changed and theme-changed, as needed
    Shell-->>Page: the summary, or declined
```

The v2 import asks one more question, on Windows only and only when v2's Startup shortcut exists, after it has
written: "Delete the shortcut that starts Gameplay Time Tracker 2 at login?", with **Delete** and **Keep**.

- **Export** (`transfer_export_via_picker`) writes one JSON file with no images and no backup blobs. Rust opens the
  save dialog:

  ```jsonc
  { "format": "gtt-export", "version": 2, "exported_at": 1765900800000, "app_version": "…",
    "games": [...], "launch_configs": [...], "processes": [...], "sessions": [...],
    "backup_configs": [...], "themes": [...], "settings": {...} }
  ```

  - IDs are UUID strings and timestamps are UTC epoch milliseconds, as in the database.
  - Never exported: secrets, launch confirmations (`confirmed_hash`), image paths and `icon_source`, built-in themes,
    running sessions, `startup.launch_on_login`, internal state (the backups root too), snapshots and blobs. Only
    registry settings are exported.
  - `backup_configs` holds one entry for each game with a save backup config: the columns of `game_backup_config`
    ([ADR 0031]). The writer always writes version 2.
  - Absolute paths are exported as they are.
  - The file is written to a temporary file in the chosen folder and then renamed. On Unix the temporary file is
    created with mode `0600`, whatever the umask, so the export (the whole library) is readable by the user only, like
    the database backups. Theme exports (`themes_export_via_picker`) use the same writer and get the same mode.
- **Versions.** A reader accepts every older version and refuses a newer one (`transfer.unsupported_version`). Within a
  version, unknown fields are refused, so every new field bumps the version. Unknown setting keys are skipped and
  listed. Version 1 (M3) had an empty `backup_configs`; version 2 (M4) fills it, and an M3 build refuses it.
- **Import** (`transfer_import_via_picker(mode)`) reads a file from a native picker: a plain regular file of at most
  32 MiB, with limits per kind. The picked path gets the typed-path text checks (on Windows no UNC or device path),
  and a link, a junction or another reparse point is refused, never followed. The limits per kind also bound the
  memory the reader uses ([ADR 0024] § Limits and validation). Every value gets the checks of the IPC command that
  would create it: names, the typed-path checks for launch targets and matchers, the URI checks, the theme
  validator, the settings registry, the session bounds of the cloud (with no session that ends after now), and for
  save backup configs the checks of `backups_config_update` and the save path check
  ([§ Local save backups](#local-save-backups)). A config whose save path fails is dropped and listed; the game
  imports without it. Then the **native** import
  review from Rust shows what the import would do, the core makes a pre-import database backup, and it imports in one
  transaction.
  - *merge*: rows are matched by id, and the file wins. A launch config that the file changes loses its launch
    confirmation; one that it leaves unchanged keeps it. Sessions that are already present are skipped, and so are
    sessions that overlap an existing session of the same game ([ADR 0025]); the summary lists both.
  - *replace*: refused while a game runs. It deletes every game with its sessions, configs and matchers, every
    custom theme and the exported settings, then imports. It keeps the local user, the built-in themes, the
    secrets, `startup.launch_on_login` and internal state. The image folders of the deleted games are removed after
    the commit.
  - Imported launch configs are never confirmed, so their first Play asks ([ADR 0018]). Imported games have no
    images; the asset pipeline gets them as for a new game.
  - Save backup configs merge by `game_id`, and the file wins. A replace import keeps every game that has snapshots,
    as a soft-deleted game with its config and snapshots, and the review says how many ([ADR 0028]).
  - The core plans the import twice: once for the review, and again inside the write transaction, on the state it
    then writes to. The counts can differ a little from what the user saw, but a program, address or save path that
    was not in the review is skipped, never written ([ADR 0031]).
  - A matcher that repeats the kind and value of another matcher of its game (with the platform's case rule) is
    skipped and listed. IDs must be unique within each array; the same ID in two arrays is allowed.
  - Timestamps outside the sessions (`created_at`, `updated_at`, `exported_at`) must be from 1970 to 9999.
  - The command returns `{ outcome: "imported", summary }`, `{ outcome: "declined" }` (the user did not approve, or
    another import runs), or `null` (the picker was cancelled, or another native dialog is open). The summary has the
    counts per kind (new, changed, unchanged, skipped), the skipped entries with their reason (at most 100 listed),
    the settings that changed and the setting keys that were skipped (at most 20 listed), the theme repairs (at most
    20 listed), and for replace what was deleted. It also counts the save backup configs (`backup_config` is a kind),
    lists the dropped ones with their reason (at most 100), and for replace counts the games kept for their backups
    and lists those that lost their `legacy_key` or `sgdb_id`. An entry that the second plan skips because the
    review did not show it has the reason `not_reviewed`.
  - Errors: `transfer.invalid_file` (details `{ array, index, field }`, never the value), `transfer.too_large`,
    `transfer.unsupported_version` (details `{ found, supported }`), `transfer.session_running` and
    `transfer.backup_failed`. Nothing is written in any of these cases.
- **Import review** ([ADR 0031]). An export file can come from someone else. Before an import writes anything, one
  native dialog from Rust shows:
  - the counts, and the settings that change by their registry keys, as in M3
  - **Programs that the import adds or changes (N)**: each executable launch config that the import adds or changes,
    with its arguments
  - **Addresses (URIs) that the import adds or changes (N)**: each URI, with its scheme
  - **Save folders that the import adds or changes (N)**: each save path

  The dialog of the JSON import is titled "Import this file?" with the buttons **Import** and **Cancel**. For a
  replace import it is titled "Replace all data with this file?", with **Replace** and **Cancel**. The dialog of the v2
  import is titled "Import Gameplay Time Tracker 2 data?", with **Import** and **Cancel**.

  Unchanged entries are not listed. Each section shows at most 15 entries, then "and N more", and each value is cut
  in the middle to at most 120 characters. A program's arguments are on a line of their own under it
  (`    arguments: …`), cut on their own, so a long target cannot hide them. Game names are not shown. Every value shown has passed checks that refuse
  control characters, line breaks and Unicode format characters, so a value cannot add a line or reorder the text. The
  core builds the text in a pure function (`transfer::confirm_request`, and `LegacyPlan::confirm_text` for the v2
  import), and the shell shows it. Both imports use the same sections.
- **Database backup.** When `data.backup_db_on_exit` is on (the default), the core runs `VACUUM INTO` and writes a
  consistent copy of the database to `<data>/backups/db/`, where `<data>` is the folder of the database. This replaces
  v2's "Backup On Exit".
  - The copy goes into a temporary file that the core first creates empty with mode `0600` (`O_EXCL`, in a `0700`
    folder on Unix), then it is renamed to `gtt-<UTC time>.db`. A backup is complete under its name or absent.
  - It runs at most once every 24 hours, not on every exit: only when the newest `gtt-*.db` is older than that by the
    time in its name. `VACUUM INTO` rewrites the whole database, and a system shutdown often cuts a slow exit short.
    The newest 7 are kept.
  - It runs in `Core::shutdown`, after the tracker has stopped and before the pool closes, inside the shell's shutdown
    timeout. It is skipped on the short exit after Windows' `WM_ENDSESSION`. A failure is logged and never blocks the
    exit. Leftover temporary files are deleted by the next run.
  - Every import (JSON or v2) first makes a `pre-import-<UTC time>.db` backup, kept 5 deep on its own. If it fails,
    the import stops before it writes anything (`transfer.backup_failed`).
  - Only names that parse as `gtt-<UTC time>.db` or `pre-import-<UTC time>.db` are counted and rotated. Other files in
    the folder stay as they are.
  - A restore of the database is by hand: quit GTT, copy a backup over `gtt.db`, and delete `gtt.db-wal` and
    `gtt.db-shm`. Images are not in a backup. A restored database whose images are gone shows the default images, and
    a refresh gets them again.

## Legacy import

The importer for v2.0.0 data is in `legacy` ([legacy-import.md](../legacy-import.md), [ADR 0027]). It follows the
order of [Export, import and database backup](#export-import-and-database-backup).

- The files are `data.json` and `settings.json`, from one folder. On Windows the default folder comes from the Known
  Folders API. On both platforms the user can pick a folder, and the core refuses a picked folder that is a link.
  The core reads only those two names, only as regular files, and at most 16 MiB of each.
- It imports no images, and gives no launch config a confirmation. The first Play of each imported game asks. On
  Linux it makes no launch config and no save backup config, because v2's paths are Windows paths.
- It imports v2's save backup settings as `game_backup_config` rows, after the save path check and the import review
  ([ADR 0032]). Run again, it matches entries to existing games by `legacy_key` and adds only a backup config to a game
  that has none. It creates no game, session or offset a second time.
- When the default folder holds v2 data, no import ran and the offer is not dismissed, the library shows a banner.
  The core keeps `legacy.imported_at` and `legacy.offer_dismissed_at` as internal state in `application_settings`.
  After the first import the banner stays hidden; the import runs again from Settings → Data.
- For data that is not in the v2.0.0 format, the page shows a button that opens the v2.0.0 release page through
  `links_open("release_v2")` ([ADR 0033]).

[ADR 0001]: ../decisions/0001-in-process-desktop-core.md
[ADR 0005]: ../decisions/0005-sgdb-game-identity.md
[ADR 0003]: ../decisions/0003-plain-http-allowed.md
[ADR 0006]: ../decisions/0006-content-addressed-backups.md
[ADR 0008]: ../decisions/0008-single-local-user.md
[ADR 0009]: ../decisions/0009-legacy-import-v2-only-with-last-session.md
[ADR 0010]: ../decisions/0010-rankings-count-every-source.md
[ADR 0013]: ../decisions/0013-sessions-written-at-minimum-length.md
[ADR 0014]: ../decisions/0014-file-paths-from-native-pickers.md
[ADR 0015]: ../decisions/0015-default-matchers-name-and-folder.md
[ADR 0016]: ../decisions/0016-most-specific-matcher-wins.md
[ADR 0017]: ../decisions/0017-built-in-dark-and-light-themes.md
[ADR 0018]: ../decisions/0018-launch-confirmations.md
[ADR 0019]: ../decisions/0019-shortcut-import.md
[ADR 0020]: ../decisions/0020-sgdb-images-and-game-identity.md
[ADR 0021]: ../decisions/0021-theme-token-list-for-the-core.md
[ADR 0022]: ../decisions/0022-time-zones-and-dst-for-stats.md
[ADR 0023]: ../decisions/0023-stats-chart-svg-without-a-library.md
[ADR 0024]: ../decisions/0024-export-format-and-import-safety-in-m3.md
[ADR 0025]: ../decisions/0025-manual-sessions-and-session-deletion.md
[ADR 0026]: ../decisions/0026-database-backup.md
[ADR 0027]: ../decisions/0027-v2-importer-in-m3.md
[ADR 0028]: ../decisions/0028-save-snapshots-and-restore.md
[ADR 0029]: ../decisions/0029-retention-and-blob-garbage-collection.md
[ADR 0030]: ../decisions/0030-the-backups-root-and-moving-it.md
[ADR 0031]: ../decisions/0031-export-format-version-2-and-the-import-review.md
[ADR 0032]: ../decisions/0032-v2-import-re-run-fills-save-backup-settings.md
[ADR 0033]: ../decisions/0033-external-links-through-fixed-link-ids.md
[ADR 0034]: ../decisions/0034-installers-updater-and-release-workflow.md
[ADR 0044]: ../decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md
[ADR 0045]: ../decisions/0045-game-identity-and-mapping.md
[ADR 0046]: ../decisions/0046-sgdb-proxy-search-and-game-lookup-in-m6.md
[ADR 0047]: ../decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md
[ADR 0050]: ../decisions/0050-the-deleted-games-view-on-the-desktop.md
