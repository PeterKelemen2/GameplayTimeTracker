# Architecture decision records

Each ADR records one decision: its context, the decision itself, and its consequences. ADRs are immutable once they
are accepted. To change a decision, add a new ADR that supersedes the old one, and set the old one's status to
`Superseded by NNNN`.

| #    | Title                                                         | Status   |
|------|---------------------------------------------------------------|----------|
| 0001 | [Desktop business logic runs in-process](0001-in-process-desktop-core.md) | Accepted |
| 0002 | [Monorepo; the C# code is removed from the rewrite branch](0002-monorepo.md) | Accepted |
| 0003 | [Cloud server allows plain HTTP, with warnings](0003-plain-http-allowed.md) | Accepted |
| 0004 | [v2 playtime is imported as a per-game offset](0004-legacy-playtime-as-offset.md) | Superseded by 0009 |
| 0005 | [The SteamGridDB ID anchors game identity](0005-sgdb-game-identity.md) | Accepted |
| 0006 | [Save backups are content-addressed snapshots](0006-content-addressed-backups.md) | Accepted |
| 0007 | [Polling tracker; sessions stored as timestamps](0007-polling-tracker-timestamp-sessions.md) | Accepted |
| 0008 | [One local user per install](0008-single-local-user.md) | Accepted |
| 0009 | [Legacy import supports v2.0.0 only, and imports the last session as a session](0009-legacy-import-v2-only-with-last-session.md) | Accepted |
| 0010 | [Rankings count every playtime source, deduplicated and labeled](0010-rankings-count-every-source.md) | Accepted |
| 0011 | [The Vue compiler checks templates for raw HTML, not oxlint](0011-raw-html-check-in-vue-compiler.md) | Accepted |
| 0012 | [The Dark theme keeps v2's footer colors below AA, for now](0012-dark-footer-contrast-accepted.md) | Superseded by 0017 |
| 0013 | [A tracked session is written once it reaches the minimum length](0013-sessions-written-at-minimum-length.md) | Accepted |
| 0014 | [Files the user picks come from native pickers in Rust, not from the webview](0014-file-paths-from-native-pickers.md) | Accepted |
| 0015 | [A game added from an exe matches on its file name and its folder; Wine paths come from `argv[0]`](0015-default-matchers-name-and-folder.md) | Accepted, amended by 0016 |
| 0016 | [The most specific matcher wins; a game in a shared folder matches on its path](0016-most-specific-matcher-wins.md) | Accepted |
| 0017 | [The built-in themes are Dark and Light, a new install follows the OS, and both meet AA](0017-built-in-dark-and-light-themes.md) | Accepted |
| 0018 | [Launch confirmations](0018-launch-confirmations.md) | Accepted |
| 0019 | [Shortcut import: what `.lnk`, `.url` and `.desktop` files become](0019-shortcut-import.md) | Accepted |
| 0020 | [SteamGridDB images and game identity in M2](0020-sgdb-images-and-game-identity.md) | Accepted, amended by 0024 |
| 0021 | [The core reads the theme token list from a JSON file that a test generates from `tokens.ts`](0021-theme-token-list-for-the-core.md) | Accepted |
| 0022 | [Stats split sessions into local days with `jiff`; a day runs from one local date start to the next](0022-time-zones-and-dst-for-stats.md) | Accepted |
| 0023 | [The stats chart is an SVG that Vue renders, with a table as its text alternative](0023-stats-chart-svg-without-a-library.md) | Accepted |
| 0024 | [The export format, and what an import may do before the M4 review](0024-export-format-and-import-safety-in-m3.md) | Accepted |
| 0025 | [Manual sessions, the overlap rule, and deleting sessions](0025-manual-sessions-and-session-deletion.md) | Accepted, amended by 0047 |
| 0026 | [Database backups: `VACUUM INTO` a private temporary file, then rename; at most one a day, on exit](0026-database-backup.md) | Accepted |
| 0027 | [The v2 importer in M3: no save paths, no images, checked paths, and a library banner instead of a wizard](0027-v2-importer-in-m3.md) | Accepted |
| 0028 | [Save snapshots and restore: picked save folders, a shared save path check, and native restore confirmations](0028-save-snapshots-and-restore.md) | Accepted, amended by 0050 |
| 0029 | [Retention is a pure function over each game's snapshots; garbage collection runs under the root lock](0029-retention-and-blob-garbage-collection.md) | Accepted |
| 0030 | [The backups root is internal state, changed only through a folder picker that moves the blob store](0030-the-backups-root-and-moving-it.md) | Accepted |
| 0031 | [Export format version 2 carries save backup configs, and every import shows a native review of what it would run or write](0031-export-format-version-2-and-the-import-review.md) | Accepted |
| 0032 | [The v2 import, run again, fills the save backup settings of the games it matches by `legacy_key`](0032-v2-import-re-run-fills-save-backup-settings.md) | Accepted |
| 0033 | [External links: the page sends a link ID, and Rust opens the fixed address for it](0033-external-links-through-fixed-link-ids.md) | Accepted, amended by 0044 |
| 0034 | [Unsigned NSIS, AppImage and deb installers, the Tauri updater from Rust only, and a tag-driven draft release](0034-installers-updater-and-release-workflow.md) | Accepted; release workflow superseded by 0035 |
| 0035 | [The M4 security review: resolved save paths, a dialog for stricter retention, and signing in a job of its own](0035-m4-security-review-decisions.md) | Accepted |
| 0036 | [One Postgres migration per milestone, an append-only audit log by trigger, and DB tests against a pinned Postgres 17](0036-postgres-schema-migrations-and-test-database.md) | Accepted, amended by 0042 and 0043 |
| 0037 | [Accounts: Argon2id behind a semaphore, email login, a setup token or env bootstrap, and hashed single-use invites](0037-accounts-passwords-bootstrap-registration-invites.md) | Accepted, amended by 0042 |
| 0038 | [Web sessions: a hashed cookie token, an Origin and header check on every write, and permissions as marker types](0038-web-sessions-csrf-and-permission-checks.md) | Accepted, amended by 0042 and 0043 |
| 0039 | [HTTP hardening: headers, a 64 KiB body limit, trusted proxies, per-replica rate limits and the server-info endpoint](0039-http-hardening-headers-limits-proxies-rate-limits.md) | Accepted, amended by 0042 and 0043 |
| 0040 | [A distroless nonroot image that you build yourself, a healthcheck subcommand, and an example compose file](0040-docker-image-and-example-compose.md) | Accepted, amended by 0042 and 0049 |
| 0041 | [The M5 web UI: shared `@gtt/ui` parts, account and admin pages, tokens kept out of the address bar, and generated API types](0041-the-m5-web-ui.md) | Accepted |
| 0042 | [The M5 security review: connection timeouts and a cap, rate-limited password changes, invites bound to their creator, a non-superuser database role, a stricter CSRF origin and ASCII usernames](0042-m5-security-review-decisions.md) | Accepted |
| 0043 | [Desktop pairing on the server: the OAuth endpoints, devices, refresh rotation with an encrypted retry grace, bearer auth and revocation](0043-desktop-pairing-oauth-devices-token-rotation-revocation.md) | Accepted, amended by 0051 |
| 0044 | [Connecting the desktop: the server URL, a native confirmation, the browser opened from Rust, the loopback listener and the stored token](0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md) | Accepted, amended by 0051 |
| 0045 | [Game identity and mapping: the resolve and map endpoints, catalog rows checked through the proxy, imported offsets, and the Identify game dialog](0045-game-identity-and-mapping.md) | Accepted, amended by 0051 |
| 0046 | [A part of the SGDB proxy in M6: search and game lookup, with a Postgres cache, single-flight and an upstream limit](0046-sgdb-proxy-search-and-game-lookup-in-m6.md) | Accepted, amended by 0051 |
| 0047 | [Session sync: the outbox, the sync worker, the batch API, tombstones and the history backfill](0047-session-sync-outbox-worker-batch-api-tombstones.md) | Accepted |
| 0048 | [The M6 web UI: read-only games, sessions and stats in the browser's time zone, the devices page, and the consent page](0048-the-m6-web-ui-games-sessions-stats-devices-consent.md) | Accepted, amended by 0051 |
| 0049 | [Recovering an admin from the command line, and no published image yet](0049-recovering-an-admin-from-the-command-line-and-no-published-image-yet.md) | Accepted |
| 0050 | [The deleted-games view on the desktop: list, restore, and purge behind a native confirmation](0050-the-deleted-games-view-on-the-desktop.md) | Accepted |
| 0051 | [The M6 security review: Change address as a new pairing, the bearer CSRF exemption only on bearer routes, SGDB names on verified catalog rows, limits on catalog growth, and native dialogs for lost changes](0051-m6-security-review-decisions.md) | Accepted |

Template: copy any ADR, and keep the headings **Status / Context / Decision / Consequences**.
