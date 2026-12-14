# GTT Desktop

## Process model

GTT Desktop is a single process ([ADR 0001]). The Tauri shell starts the `desktop-core` runtime. The Vue UI runs in
the webview and talks to the core only through typed Tauri commands (request/response) and events (push).

The app keeps running in the system tray when the window is closed, so tracking continues. Quitting from the tray
stops tracking. `tauri-plugin-single-instance` is required: two instances would track every session twice.

```
desktop-core
├── db          SQLite pool, migrations, WAL mode
├── tracker     process polling → session state machine
├── sessions    session persistence, crash recovery, manual sessions
├── games       games, launch configs, process matchers
├── launcher    starts executables / URIs
├── assets      icon extraction, hero generation, SGDB fetch, image store
├── themes      theme profiles, built-in themes, validation
├── settings    typed settings registry over application_settings / user_settings
├── backups     content-addressed save snapshots, restore, retention
├── stats       per-day aggregation, totals
├── transfer    JSON export/import, legacy v2 import
├── cloud       cloud accounts, auth, sync outbox (later milestone)
└── events      internal broadcast bus; the shell forwards it to the webview
```

`desktop-core` exposes a `Core` handle (cheap to clone, `Arc` inside) that has one service per module. The Tauri shell
holds it in managed state. Tests build a `Core` with an in-memory SQLite database and a fake process source.

## Data locations

The app uses the platform's app directories (resolved through Tauri's path API), not `Documents/`:

| Purpose  | Windows                                   | Linux                                      |
|----------|-------------------------------------------|--------------------------------------------|
| Database | `%APPDATA%\GameplayTimeTracker\gtt.db`    | `~/.local/share/GameplayTimeTracker/gtt.db`|
| Images   | `…\GameplayTimeTracker\images\`           | `…/GameplayTimeTracker/images/`            |
| Backups  | configurable, default `…\backups\`        | configurable, default `…/backups/`         |
| Logs     | `%LOCALAPPDATA%\GameplayTimeTracker\logs\`| `~/.local/state/GameplayTimeTracker/logs/` |

The database stores image and backup paths relative to their root, so the user can move the root folder.

## IPC surface

Commands and events are declared in Rust and exported with `tauri-specta`, which generates the TypeScript bindings.
The UI never calls `invoke` with a string literal.

Commands are grouped by module. Examples:

- `games_list`, `games_get`, `games_create_from_path`, `games_update`, `games_delete`
- `launch_configs_*`, `processes_*` (matchers)
- `launcher_launch(game_id, launch_config_id?)`
- `assets_refresh(game_id, mode: SgdbFull | HeroFromIcon | IconFromExe)`, `assets_set_custom(game_id, kind, path)`
- `sessions_list(range)`, `sessions_add_manual`, `sessions_delete`
- `stats_daily(game_id?, from, to, tz)`, `stats_totals`
- `themes_*`, `settings_get_all`, `settings_set`
- `backups_*`, `transfer_export`, `transfer_import`, `legacy_detect`, `legacy_import`

Events:

| Event                    | Payload                                        | When                                              |
|--------------------------|------------------------------------------------|---------------------------------------------------|
| `session-started`        | `{ session_id, game_id, started_at }`          | A tracked process appears                         |
| `session-ended`          | `{ session_id, game_id, started_at, ended_at }`| No matching process is left after the grace period|
| `games-changed`          | `{ game_ids }`                                 | Any change to games, configs or matchers          |
| `assets-changed`         | `{ game_id }`                                  | An icon or hero image was written                 |
| `backup-progress`        | `{ game_id, snapshot_id?, phase, done, total }`| While a backup or restore runs                    |
| `settings-changed`       | `{ keys }`                                     | A setting changed (including from another window) |
| `sync-status`            | `{ account_id, state, pending }`               | Cloud sync state changes                          |

**Live clock.** The core does not send ticks. On `session-started`, the UI starts a local timer and shows
`now - started_at`. On `session-ended`, it stops the timer. On window open, the UI calls `sessions_active()` to
restore the timers of sessions that are already running.

## Tracking

### Process source

Every `tracking.poll_interval_ms` (default 2000), the tracker gets a process snapshot through a `ProcessSource`
trait:

- The production implementation uses `sysinfo`. It refreshes only the process list, executable path and command
  line, without CPU or memory, which keeps each poll cheap.
- Tests use a scripted fake.

The tracker matches each process against `game_processes` rows. Each row is a matcher:

| Matcher kind      | Matches when                                                            |
|-------------------|-------------------------------------------------------------------------|
| `exe_name`        | The executable file name equals the value. Default kind; case-insensitive on Windows. |
| `exe_path`        | The full executable path equals the value                               |
| `cmdline_contains`| The command line contains the value (for launchers, Java, Wine/Proton)  |

On Linux, do not match only on `/proc/<pid>/comm`, because the kernel truncates it to 15 characters. Match on the
basename of `/proc/<pid>/exe` and on `argv[0]`. A Proton or Wine game usually shows up as `Game.exe` in `argv[0]`, while
its `exe` link points at the Wine loader. Test with real Proton titles before the first release.

v2 matched on the executable name without its extension. The legacy importer converts each old entry into an `exe_name`
matcher.

### Session state machine

The tracker tracks each game separately:

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Running: matching process seen
    Running --> Running: match seen again within grace period
    Running --> Idle: no match for grace period (ended_at = last_seen)
```

- **Start.** On the first poll that matches a game, the tracker inserts a `game_session` row with `started_at = now`,
  `last_activity_at = now` and `ended_at = NULL`, then emits `session-started`.
- **Heartbeat.** While the game runs, the tracker updates `last_seen` in memory on every poll, and writes
  `last_activity_at` to the database at most every `tracking.heartbeat_interval_s` (default 30 s).
- **End.** When no matching process is seen for `tracking.grace_period_ms` (default 2 polls), the tracker sets
  `ended_at = last_seen` and emits `session-ended`. The grace period covers launchers that restart the game process.
- **Several processes for one game** keep one session open as long as any one of them is alive. **Several games
  running at once** each get their own session.
- **Short sessions.** The tracker keeps sessions shorter than `tracking.min_session_s` (default 10 s) in memory only
  and never writes them. This removes noise from crash-on-launch or a misconfigured matcher.

### Failure handling

- **Crash or power loss.** On startup, the core closes every session with `ended_at IS NULL` and sets
  `ended_at = last_activity_at`. At most one heartbeat interval of playtime is lost.
- **Sleep or hibernate.** If the wall-clock gap between two polls is greater than `3 × poll_interval`, the system
  probably slept. The tracker closes any running sessions at the last poll before the gap. If the game still runs
  after resume, it opens a new session. Time spent asleep is never counted as playtime.
- **Clock changes.** Within one session, the tracker measures elapsed time with a monotonic clock and computes
  `ended_at = started_at + elapsed`. A manual clock change then cannot make a session negative or inflate it.

### Manual sessions

v2 let users edit total playtime by hand. The rewrite does not allow that. Instead, the user can add a manual session
(`source = 'manual'`) with a start time and duration, and can delete sessions. The v2 importer adds one session per game
with `source = 'imported'` ([legacy-import.md](../legacy-import.md#playtime)). Totals always equal the sum of sessions
plus `game.imported_seconds` ([ADR 0009]).

## Stats

- `stats_daily` splits each session at local midnight in the requested IANA time zone, then sums per day. A session
  from 22:00 to 03:00 adds 2 h to day 1 and 3 h to day 2. This replaces the v2 rule that carried time past
  24 h over to the next day.
- All sessions are kept. The 7-day limit from v2 is gone. Indexes on `(game_id, started_at)` and
  `(local_user_id, started_at)` keep range queries fast. Each session row takes about 100 bytes, so 10 years of
  daily play is well under 1 MB.
- Stats exclude `imported_seconds` from daily charts, because that time has no date. Totals include it.

## Launcher

Each game has zero or more `game_launch_config` rows. One of them is the default.

| `kind`       | Behavior                                                                                          |
|--------------|---------------------------------------------------------------------------------------------------|
| `executable` | Spawns `executable_path` with the parsed `launch_arguments` in `working_directory`. The child is detached, so closing GTT does not kill the game. |
| `uri`        | Opens a URI through the OS (`steam://rungameid/…`, `heroic://…`). Tracking then depends only on matchers. |

- **Windows shortcuts.** Adding a `.lnk` or `.url` file resolves it to an executable plus arguments, or to a URI.
  v2 did the same for `.lnk` files.
- **Linux.** Adding a `.desktop` file reads `Exec` and `Icon` from it. Adding an executable uses it directly.
- **Argument parsing.** Arguments are stored as the user typed them, and split with Windows rules on Windows and
  POSIX shell-word rules on Linux. Nothing runs through a shell.
- **Missing executable.** If the target no longer exists when the user clicks Play, an error modal says so and offers
  **Locate…**. The file picker opens in the nearest folder that still exists. The chosen file updates the launch
  config's `target`. If the file name changed, the modal also offers to update the matching `exe_name` matcher.

## Assets (icons and hero images)

Images live in `images/<game_id>/icon.png` and `images/<game_id>/hero.png`. The UI loads them through Tauri's asset
protocol, which is scoped to the images directory only. Each file name carries a version suffix
(`icon.<hash8>.png`), so the webview cache never shows a stale image.

Sources, in the order the setting `assets.prefer_sgdb` selects:

1. **SteamGridDB.** The core searches by game name, or uses `game.sgdb_id` if one is set, then downloads an icon and
   a hero. The core uses the user's own API key, or the connected cloud's proxy if one is available
   ([cloud.md § SGDB proxy](cloud.md#steamgriddb-proxy)).
2. **Executable icon.** On Windows, and for `.exe` files on Linux, `pelite` reads the PE resources and the core picks
   the largest icon. For native Linux binaries, the core uses the `Icon` entry of a `.desktop` file when one
   exists.
3. **Generated hero.** The core scales the icon up, blurs it and darkens it with a gradient to fill a 1920×620
   banner, then draws the sharp icon on top. This reproduces v2's "Hero Local" option in Rust with the `image` crate.
4. **Default images** bundled with the app.

The refresh options from v2 (`Full SGDB`, `Hero Local`, `Icon Local`) map to `assets_refresh(mode)`. The user can
also set a custom image file.

## Settings

Settings are typed in Rust. A registry declares, for each setting, its key, scope, type, default value and
validation. Values are stored as JSON text.

- **`application_settings`** holds per-machine settings: `startup.launch_on_login`, `startup.start_minimized`,
  `window.close_to_tray`, `tracking.*`, `backups.root_dir`, `data.backup_db_on_exit`.
- **`user_settings`** holds per-user preferences: `ui.layout` (`horizontal` | `vertical` | `compact`),
  `ui.reduced_motion`, `games.quick_add`, `assets.prefer_sgdb`, `stats.week_start`.

Secrets never go into either table. The SGDB API key and cloud refresh tokens go into the OS credential store
through the `keyring` crate. On Linux systems without a Secret Service provider, they go into a `0600` file and the
UI shows a warning.

v2's "Saving Frequency" setting is gone. Every change is written to the database when it happens.

## Themes

A theme profile is a versioned JSON document in `theme_profile.settings`:

```jsonc
{
  "version": 1,
  "colors": {
    "background": "#1E2030",
    "cardStart": "#414769",
    "cardEnd": "#2E324A",
    "text": "#DAE4FF",
    "textMuted": "#9AA3C7",
    "progressStart": "#89ACF2",
    "progressEnd": "#B7BDF8",
    "running": "#C3E88D",
    "button": "#3BC9E3",
    "buttonPositive": "#90EE90",
    "buttonNegative": "#ED0C0C",
    "footer": "#3377A6",
    "footerText": "#DAE4FF",
    "shadow": "#151515"
    // …one entry per themable surface; see frontend.md for the full token list
  },
  "shape": { "radiusSmall": 4, "radiusMedium": 8, "radiusLarge": 14 },
  "effects": { "shadows": true, "shadowStrength": 0.35, "gradients": true, "blur": false },
  "motion": { "enabled": true, "durationScale": 1.0 }
}
```

- The core validates the document against the current version and migrates older versions forward. Unknown keys are
  dropped, and missing keys take the built-in default.
- The built-in themes `Dark` and `Pink`, ported from v2, are seeded and read-only. To change one, the user duplicates
  it.
- `local_users.active_theme_profile_id` selects the active theme. The UI turns the document into CSS custom
  properties ([frontend.md § Theming](frontend.md#theming)).
- The user can export a theme to a `.gtt-theme.json` file and import it. Theme files contain no secrets and no paths.

## Local save backups

Snapshots are content-addressed ([ADR 0006]). Schema: [desktop-schema.md](../data/desktop-schema.md).

```
<backups.root_dir>/
└── blobs/
    └── ab/
        └── abcdef…(sha256)     one file per unique content
```

### Creating a snapshot

1. Walk `save_path`, honoring the optional include and exclude globs. The walk does not follow symlinks.
2. For each file, reuse the cached hash if `(relative_path, size, mtime)` is unchanged since the previous snapshot.
   Otherwise, stream the file through SHA-256.
3. Copy each unknown blob to `blobs/<aa>/<hash>.tmp`, `fsync` it, then rename it to its final name. A blob is never
   visible half-written.
4. In one transaction, insert the `backup_snapshot` row and its `backup_snapshot_file` rows.

### Triggers

| Trigger     | When                                                                                                                      |
|-------------|---------------------------------------------------------------------------------------------------------------------------|
| `auto`      | On `session-ended`, if `game_backup_config.auto_enabled` is set and the session is at least `min_session_minutes` long. |
| `manual`    | When the user asks, at any time.                                                                                          |
| `pre_restore` | Always, before a restore overwrites anything, so a restore can be undone.                                               |

### Restore

1. Write each file to `<path>.gtt-restore.tmp`, then rename it into place.
2. Delete files that are not in the snapshot only if the user chose "exact restore".
3. Validate every `relative_path` before any write: no `..`, no absolute paths, no drive prefixes, and the
   resolved path must stay inside `save_path`.
4. Refuse to restore while the game is running.

### Retention

Each game has two retention policies:

- one for **auto** snapshots
- one for **manual** snapshots, which also covers `pre_restore` and `cloud_restore` snapshots

A policy has two optional limits and a rule that joins them. The UI shows it as one sentence:

> Keep the newest **[N]** snapshots **[and | or]** snapshots newer than **[X]** days.

| Rule  | A snapshot is kept when…                         | Effect                    |
|-------|--------------------------------------------------|---------------------------|
| `or`  | it is among the newest N, **or** newer than X days | Keeps more (the default) |
| `and` | it is among the newest N **and** newer than X days | Keeps less               |

- If only one limit is set, the rule has no effect. If neither is set, nothing is deleted automatically.
- Defaults: auto keeps snapshots newer than 30 days. Manual has no limits, so manual snapshots are kept until the user
  deletes them.
- The newest snapshot of a game is never deleted by retention, whatever the policy says.
- A daily job applies the policies, and so does a run after each new snapshot.
- Blobs that no snapshot references are garbage-collected afterwards.

## Export, import and database backup

- **Export** writes one JSON file with no images and no backup blobs:

  ```jsonc
  { "format": "gtt-export", "version": 1, "exported_at": "…", "app_version": "…",
    "games": [...], "launch_configs": [...], "processes": [...], "sessions": [...],
    "backup_configs": [...], "themes": [...], "settings": {...} }
  ```

  Secrets are never exported. Absolute paths are exported as they are, and the importer warns about paths that do not
  exist.
- **Import** offers two modes:
  - *merge*: upsert by id, and skip sessions that are already present.
  - *replace*: delete all data first, then import, after the core makes a database backup.
- **Database backup.** When `data.backup_db_on_exit` is on, the core runs `VACUUM INTO` and writes a consistent copy
  of the database to `backups/db/`. It keeps the last N copies. This replaces v2's "Backup On Exit".

## Legacy import

See [legacy-import.md](../legacy-import.md).

[ADR 0001]: ../decisions/0001-in-process-desktop-core.md
[ADR 0009]: ../decisions/0009-legacy-import-v2-only-with-last-session.md
[ADR 0006]: ../decisions/0006-content-addressed-backups.md
