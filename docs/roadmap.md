# Roadmap

The milestones are listed in build order. Each one ends in something that runs. The desktop app reaches a
public release (M4) before any cloud work starts.

## M0: Scaffold

- Create the Cargo and pnpm workspaces, laid out as in [overview.md](architecture/overview.md#repository-layout).
- Add an empty Tauri app that builds on Windows and Linux.
- Add an empty axum server that serves an empty Vue app.
- Set up CI:
  - `cargo fmt --check`, `clippy -D warnings`, `cargo test`
  - oxlint, oxfmt check, `vue-tsc`, vitest
  - Tauri build matrix (Windows, Linux)
  - path filters, so a change only builds what it affects
- Build the `@gtt/ui` router and theme engine, with tests.

## M1: Tracking core

- `desktop-core`: SQLite, migrations, settings registry, `Core` handle.
- Games CRUD from an executable path, launch configs and process matchers.
- The tracker with the `ProcessSource` trait, the session state machine, heartbeats, crash recovery and sleep
  detection. Cover it with scripted-process tests.
- UI: library view (one layout), add-game flow, live clock driven by events, tray, single instance.
- Webview hardening from the start: strict CSP, Tauri capabilities, and the raw-HTML template check
  ([desktop.md § Webview hardening](architecture/desktop.md#webview-hardening),
  [ADR 0011](decisions/0011-raw-html-check-in-vue-compiler.md)).
- Tracker performance check: measure the CPU time of one poll on Windows with 300+ processes, with exe paths and
  command lines cached per process.

**Gate before M2: Proton and Wine investigation.** Do not start M2 until this is done.

- Test the tracker on Linux with real Proton and Wine titles: Steam with Proton, Heroic and Lutris.
- Record what `exe`, `argv[0]` and the command line look like for each one.
- Decide the default matcher for games added from a Wine prefix, and record the result in an ADR.

**Done:** see the [Proton and Wine investigation](proton-wine-investigation.md) and
[ADR 0015](decisions/0015-default-matchers-name-and-folder.md).

**Implement ADR 0015** (amended by [ADR 0016](decisions/0016-most-specific-matcher-wins.md)). M1 ends with this, so
that M2 starts on a tracker that works for Wine and Proton games.

- The `exe_folder` matcher kind and its migration, and the two default matchers (name and folder) with the checks for
  folders that are too broad.
- The most specific match wins: `exe_path`, then the deepest `exe_folder`, then names and command lines.
- On Linux, `argv[0]` converted to a Linux path for Wine processes, through the prefix's `dosdevices`.
- The UI label and help for "Program folder", and the note on the game page when a game gets no folder matcher.
- Scripted-process tests for every `argv[0]` form in the investigation, and a Linux run of the poll benchmark.

## M2: Parity with v2, part 1

- Launcher: executables, URIs, `.lnk` and `.url` on Windows, `.desktop` on Linux.
- Assets: exe icon extraction, hero generation, direct SGDB with the API key in the OS keyring.
- Themes: built-in themes, editor generated from the token list, shadows, radius and motion options,
  import and export.
- All three layouts. Autostart.

**Done.** The launcher with native confirmations ([ADR 0018](decisions/0018-launch-confirmations.md)), games from
shortcut files ([ADR 0019](decisions/0019-shortcut-import.md)), the asset pipeline with SGDB
([ADR 0020](decisions/0020-sgdb-images-and-game-identity.md)), theme profiles, the editor and System mode
([ADR 0017](decisions/0017-built-in-dark-and-light-themes.md),
[ADR 0021](decisions/0021-theme-token-list-for-the-core.md)), the three layouts and autostart. A security review of
the whole milestone closed three gaps: shortcut arguments, launcher URIs and icon reads now all need a native pick
or a confirmation. The Windows code paths are not tested on Windows yet.

## M3: Parity with v2, part 2

- Stats: daily chart with midnight splitting, totals.
- Manual sessions.
- JSON export and import, and the database backup on exit.
- v2.0.0 importer, including the imported last session, tested against fixtures.

**Done.** Stats with DST-aware days ([ADR 0022](decisions/0022-time-zones-and-dst-for-stats.md)), and the stats page
with an SVG chart and no chart library ([ADR 0023](decisions/0023-stats-chart-svg-without-a-library.md)). Manual
sessions, session deletion and the session list ([ADR 0025](decisions/0025-manual-sessions-and-session-deletion.md)).
JSON export and import, in merge and replace modes
([ADR 0024](decisions/0024-export-format-and-import-safety-in-m3.md)). The database backup on exit and before every
import ([ADR 0026](decisions/0026-database-backup.md)). The v2.0.0 importer, with the imported last session and a
banner in the library instead of a wizard ([ADR 0027](decisions/0027-v2-importer-in-m3.md)). A security review of the
whole milestone closed its gaps: exports are written with mode `0600`, the readers cap their memory while they read an
import, a link in a picked import path is refused, only one native dialog is open at a time, and the import
confirmation names the settings that change. The Windows code paths are tested only by CI.

## M4: Local backups, then the first public release (desktop 3.0.0)

- Content-addressed snapshots: auto, manual and pre-restore. Restore and blob garbage collection.
- Restore safety tests: symlinks and junctions inside the save folder, Windows device names, `:` in paths, and exact
  restore into a home or system folder.
- Import review for launch targets, URIs and save paths. It must land before any import accepts save paths
  ([ADR 0024](decisions/0024-export-format-and-import-safety-in-m3.md)).
- Export format version 2, with the save backup configs. An M3 build refuses it.
- Run the v2 import again to fill the save backup settings of the games that it matches by `legacy_key`. It creates no
  game, session or offset a second time ([ADR 0027](decisions/0027-v2-importer-in-m3.md)).
- An external-link mechanism, so that the app can open a web address in the system browser. The error for data that
  is not in the v2.0.0 format shows the release address as plain text until then
  ([desktop.md § Webview hardening](architecture/desktop.md#webview-hardening)).
- Retention policies for auto and manual snapshots: newest N and/or newer than X days.
- **Unsigned** installers (MSI or NSIS for Windows; AppImage and deb for Linux), and the Tauri updater. The Tauri
  updater still signs its update packages with its own key, which costs nothing. The release notes explain the
  SmartScreen warning on Windows.
- The `v2.0.0` release notes link to the new app and to the import guide.
- On Linux, when Play fails with `launcher.not_executable` on a Windows `.exe`, the message says what works instead:
  add the game through its launcher's link (Steam, Heroic, Lutris and others) or through the `.desktop` shortcut
  that Wine made for it. Launching through Wine itself is in the [Backlog](#backlog).

**Done.** Save snapshots with a save folder from a native picker, one save path check, and restores that open every
folder from its parent's handle and ask in a native dialog ([ADR 0028](decisions/0028-save-snapshots-and-restore.md)).
Retention with blob garbage collection ([ADR 0029](decisions/0029-retention-and-blob-garbage-collection.md)), and a
backups root that moves with its blobs ([ADR 0030](decisions/0030-the-backups-root-and-moving-it.md)). Export format 2
and the native import review ([ADR 0031](decisions/0031-export-format-version-2-and-the-import-review.md)), and the v2
import re-run that fills the save backup settings
([ADR 0032](decisions/0032-v2-import-re-run-fills-save-backup-settings.md)). External links through fixed link IDs
([ADR 0033](decisions/0033-external-links-through-fixed-link-ids.md)). The NSIS, AppImage and deb installers, the
updater from Rust only, and the release workflow
([ADR 0034](decisions/0034-installers-updater-and-release-workflow.md)). The Linux message for a Windows `.exe`. The
release notes and the [import guide](guides/import-from-v2.md) are written; the release itself is not published yet. A
security review of the whole milestone closed its gaps
([ADR 0035](decisions/0035-m4-security-review-decisions.md)): the updater key now reaches only a signing job that runs
no project code, and each signature names its version; a save path is also checked after its links are resolved, and
on Windows a trailing dot or space or an 8.3 short name is refused; a stricter retention policy asks in a native
dialog; a restore keeps the save folder's handle from the plan to the last write; garbage collection and the root move
work through folder handles; and OneDrive placeholders are no longer taken for links. The Windows code paths
(junctions and reparse points, handle-based deletes, the NSIS installer and its update) are tested only by CI or not
at all, and the release workflow has not run yet.

## M5: Cloud foundation

- Postgres, migrations, users, Argon2id, bootstrap admin, registration modes, roles and permissions.
- Web sessions and CSRF. Web UI login, profile and admin user management, including the manual password reset.
- Security headers, body size limits and the general rate limiter. Argon2id behind a semaphore, with a dummy hash for
  unknown accounts.
- Docker image and the example compose file. Operator guide covering TLS, proxies and backups.

**Done.** Postgres with one migration per milestone, an append-only audit log by trigger, and DB tests against a
pinned Postgres 17 ([ADR 0036](decisions/0036-postgres-schema-migrations-and-test-database.md)). Argon2id behind a
semaphore with a dummy hash, the setup token and the env bootstrap, registration modes and invites
([ADR 0037](decisions/0037-accounts-passwords-bootstrap-registration-invites.md)). Web sessions with hashed tokens, the
CSRF header and Origin check, `must_change_password` enforced by the server, and permission marker types
([ADR 0038](decisions/0038-web-sessions-csrf-and-permission-checks.md)). Security headers, the 64 KiB body limit,
trusted proxies, per-replica rate limits and `server-info`
([ADR 0039](decisions/0039-http-hardening-headers-limits-proxies-rate-limits.md)). The distroless image with a
healthcheck subcommand, the example compose file and a CI image build, with no published image
([ADR 0040](decisions/0040-docker-image-and-example-compose.md)). The web UI with setup, login, registration, profile
and admin pages, with shared styles in `@gtt/ui` ([ADR 0041](decisions/0041-the-m5-web-ui.md)). The
[operator guide](guides/cloud-operator.md) covers TLS, proxies, backups and upgrades. A security review of the whole
milestone closed its gaps ([ADR 0042](decisions/0042-m5-security-review-decisions.md)): connection timeouts and a
connection cap; the login limits now also cover the password change; an invite stops working when its creator loses
admin rights; the example connects as a database role that is not a superuser; a host name without `GTT_PUBLIC_URL`
no longer gives a server origin from the `Host` header; the temporary password cannot be reused as the new one; and
usernames are ASCII, with no invisible characters in display names. Not tested: the server behind a real reverse proxy
with TLS (only Caddy with `tls internal` ran locally, and the nginx and Traefik configs not at all), several replicas
(each one has its own rate limits and logs its own setup token), Docker's userland proxy with IPv6 clients, HTTP/2 abuse, whether
browsers keep the setup URL in their history despite `replaceState`, and the image built from a clean cache (only CI
does that).

## M6: Pairing and session sync

- `/oauth/authorize` and `/oauth/token` with PKCE and loopback redirect. Devices, token rotation, revocation.
- Tests for refresh rotation: a lost response retried within the grace window, a replay after it, a random secret,
  and two concurrent refreshes.
- Desktop: cloud accounts and the sync outbox.
- Game mapping, with the Identify game dialog.
- Session sync with history backfill.
- Web UI: games, sessions, stats, devices.

**Done.** Pairing with `/oauth/authorize` and `/oauth/token`: PKCE with a loopback redirect, a consent page that never
builds a redirect, 90-day sliding device sessions, refresh rotation by compare-and-swap with the 2-minute retry grace
kept encrypted in Postgres under a key from the old token, theft detection, device succession on a new pairing, bearer
auth with its own CSRF and rate-limit rules, and the devices API
([ADR 0043](decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md)). The rotation tests cover a
lost answer retried in the grace, a replay after it, a random secret and two concurrent refreshes. The desktop connects
through a native confirmation, opens the sign-in page from Rust, and keeps the refresh token in the credential store
([ADR 0044](decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md)). Game mapping
with the Identify game dialog, catalog rows checked through the SGDB proxy, and imported offsets
([ADR 0045](decisions/0045-game-identity-and-mapping.md)); SGDB search and game lookup in the proxy, with a Postgres
cache, single-flight and limits ([ADR 0046](decisions/0046-sgdb-proxy-search-and-game-lookup-in-m6.md)). Session sync
through an outbox written in the same transaction as each change, a sync worker with backoff and the failure matrix,
the batch and tombstone APIs, and the history backfill
([ADR 0047](decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md)). The web UI's games, sessions, stats
(daily totals in the browser's time zone) and devices pages
([ADR 0048](decisions/0048-the-m6-web-ui-games-sessions-stats-devices-consent.md)). The `reset-password` subcommand
recovers an admin, and no image is published yet
([ADR 0049](decisions/0049-recovering-an-admin-from-the-command-line-and-no-published-image-yet.md)). The desktop has a
view of deleted games with restore and purge ([ADR 0050](decisions/0050-the-deleted-games-view-on-the-desktop.md)). A
security review of the whole milestone closed its gaps ([ADR 0051](decisions/0051-m6-security-review-decisions.md)):
Change address is now a new pairing and never sends a token to an unconfirmed address; the bearer CSRF exemption
applies only to bearer routes; a verified catalog row takes SGDB's name; new catalog rows and the SGDB lookups of a sync
are limited per user; a pending consent request expires; the loopback listener caps concurrent connections only; and
Forget server and the replace step ask in a native dialog. Not tested: pairing against the real server end to end (the
desktop tests use a fake server, and the server tests a scripted client), pairing through a real reverse proxy with
TLS, the Windows Credential Manager with a refresh token, the native dialogs and the browser opening on Windows, the
SGDB proxy against the real SGDB, several replicas (the limits stay per replica, while the grace works across them),
and the totals of a user with years of history ([open question](open-questions.md#the-cost-of-a-users-all-time-totals-before-m8)).

## M7: Save sync

- Resumable uploads, `blobs:check`, snapshot commit, retention and trash on the server.
- Quota reservation for open uploads, blob GC with the grace period, and a test that runs a commit and GC at the same
  time.
- Desktop snapshot upload and restore from the cloud.
- Web UI: browse snapshots, download as zip.
- Admin save access behind the confirmation string, with audit logging.
- The "restore saves from an existing game?" step in the add-game flow.

## M8: Social and polish

- Presence, the SSE feed, public profiles, shared stats for identified games.
- Rankings: per game and overall, weekly and all-time.
- Private session from the web UI and the tray.
- Profile pictures with two-way sync.
- SGDB proxy: the asset and image routes with the image cache, and its status for admins. Search and game lookup
  come with M6 ([ADR 0046](decisions/0046-sgdb-proxy-search-and-game-lookup-in-m6.md)).
- Admin catalog merge, quotas and audit log view.

## Backlog

These items are not scheduled. Each one needs its own design round before it is put into a milestone.

- **1.x data converter.** Do this only if users ask for it. It would be a static public web page that converts a 1.x
  `data.json` to the v2.0.0 format, so the desktop app never needs 1.x code.
- **S3-compatible blob storage** (MinIO, R2) behind the `BlobStore` trait. The local volume is enough for v1.
- **Launching Windows games through Wine on Linux.** A Windows `.exe` picked on Linux has no execute bit, so Play
  fails with `launcher.not_executable` ([ADR 0018](decisions/0018-launch-confirmations.md)). Games from a launcher
  start through its link, and a plain Wine install through its `.desktop` shortcut; only an `.exe` picked directly
  has no way to start. The design round needs an ADR for: which prefix and which `wine` or Proton binary to use, how
  a prefix becomes trusted without the webview naming a path
  ([ADR 0014](decisions/0014-file-paths-from-native-pickers.md)), and what the confirmation hash covers.
- **Federation and multiple servers.** Connecting one desktop install to several servers at the same time, and
  sharing catalog data between servers. The schema allows several `cloud_accounts`, but nothing is designed beyond
  that.
