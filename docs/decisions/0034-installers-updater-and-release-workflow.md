# 0034: Unsigned NSIS, AppImage and deb installers, the Tauri updater from Rust only, and a tag-driven draft release

**Status:** Accepted (2026-12-17). § The release workflow is superseded by [ADR 0035](0035-m4-security-review-decisions.md).

## Context

M4 ends with the first public release of the new app, desktop 3.0.0
([roadmap](../roadmap.md#m4-local-backups-then-the-first-public-release-desktop-300)). It needs installers for Windows
and Linux, a way to deliver later versions, and a repeatable way to build a release. The roadmap allows MSI or NSIS on
Windows, asks for AppImage and deb on Linux, and says that the installers are **unsigned**: a code signing certificate
costs money every year. The Tauri updater signs its own update packages with a key of its own, which costs nothing.

Constraints from earlier decisions:

- The page is possibly hostile ([ADR 0014]). An updater that the page can drive could install an older or another
  package, or restart the app at a bad moment.
- Plugins that only Rust uses get no permission in the page (desktop.md § Webview hardening).
- The repository pins every GitHub Action by commit SHA and gives each job the least permissions.

## Decision

### Installers

- **Windows: NSIS only**, with `installMode: "currentUser"`. It installs for the current user, needs no administrator
  rights and no UAC prompt, and the updater can replace it without them. No MSI: an MSI installs per machine and needs
  administrator rights for every update.
- **Linux: AppImage and deb.** The bundle targets in `tauri.conf.json` become `nsis`, `appimage` and `deb`. The
  Linux build runs on the oldest Ubuntu runner that GitHub offers (`ubuntu-22.04` today), so the AppImage runs on
  systems with an older glibc.
- **Unsigned.** Windows SmartScreen warns about an unsigned installer from an unknown publisher. The release notes say
  why, and how to continue (**More info**, then **Run anyway**).

### The updater

- `tauri-plugin-updater`, with `bundle.createUpdaterArtifacts: true`. The build signs each update package (the NSIS
  installer, the AppImage) with the updater key.
- **One endpoint:**
  `https://github.com/PeterKelemen2/GameplayTimeTracker/releases/latest/download/latest.json`. GitHub's "latest"
  release is the newest published release that is not a draft and not a pre-release.
- **The public key** is in `tauri.conf.json` (`plugins.updater.pubkey`). The plugin installs a package only when its
  signature matches that key. A failed check installs nothing (`updates.bad_signature`).
- **Rust only.** The shell drives the updater. The page has no `updater:*` permission, and a test checks
  `capabilities/main.json` for it. The page can only call `updates_check()` and read the setting.
- **The setting** `updates.check_on_start` (registry, application scope, boolean, default `true`, exported like other
  registry settings). Settings has the toggle and a **Check for updates** button.
- **The check at start** runs once for each start, 10 seconds after the core opens, when the setting is on. Debug
  builds never check at start. It never shows an error: a failure (offline, a GitHub error) is logged as a warning,
  without the URL. When there is no update, it shows nothing.
- **`updates_check()`** runs the same check at once, and returns `up_to_date`, `declined`, `installing` or
  `opened_releases_page`, or fails with `updates.check_failed`, `updates.install_failed` or `updates.bad_signature`.
  The page shows "You have the newest version" or the error.
- **A 404 is "no update".** Until 3.0.0 is published, GitHub's latest release is v2.0.0, which has no `latest.json`.
  The 404 must not show as an error.
- **The question** is a native message dialog from Rust, in the shell's one native-dialog slot: "Version X is
  available. Install it and restart Gameplay Time Tracker?", with **Install** and **Later**. X is the version from
  `latest.json`, shown only when it parses as a semantic version greater than the running one; the release notes in
  `latest.json` are not shown. When a game runs, the dialog adds that its session ends now and a new one starts after
  the restart. Only **Install** installs. When the slot is busy, the check at start asks nothing this time, and
  `updates_check()` returns `declined`.
- **Installing.** After **Install**, the shell downloads the package while the app keeps running, and emits
  `update-status { state, done_bytes, total_bytes }` (`downloading`, then `installing`) for the page. The plugin checks
  the signature. Then the shell waits for the backups root lock, so a running restore or root move ends first
  ([ADR 0028], [ADR 0030]), runs the normal graceful shutdown (the tracker stops and ends its sessions, the daily
  database backup runs), and installs. On Windows the NSIS installer runs in passive mode
  (`plugins.updater.windows.installMode: "passive"`) and starts the new version. On Linux the AppImage is replaced and
  the shell restarts it.
- **A deb install cannot update itself.** On Linux, when `$APPIMAGE` is not set, the app runs from a package. The
  dialog then says: "Version X is available. Install it with your package manager or from the releases page. Open the
  releases page?", with **Open** and **Later**. **Open** opens the `releases` link of [ADR 0033] through the same
  Rust function as `links_open`.
- A check sends one HTTPS request to GitHub, with no data about the user. The Settings text says that the check at
  start contacts GitHub.

### The key pair

- The maintainer generates the updater key pair locally (`tauri signer generate`), with a password.
- The private key and its password go into the GitHub secrets `TAURI_SIGNING_PRIVATE_KEY` and
  `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`. They are never committed. A local copy of the private key is kept offline:
  a lost key means that installed copies can never update again, and the users must reinstall by hand.
- The public key is committed in `tauri.conf.json`.

### The release workflow

`.github/workflows/release.yml`:

- **Trigger:** a push of a tag that matches `v3.*`. No `workflow_dispatch` and no other trigger, so every release
  comes from a tag, and a release run never sees code from a pull request.
- **Permissions:** `contents: read` for the workflow. Only the jobs that create the release and upload to it get
  `contents: write`, and nothing else.
- **Jobs:**
  1. `check` (read only): the tag equals `v` + the version of the desktop app (the workspace `version` in
     `Cargo.toml`). A mismatch fails the run before anything is built.
  2. `draft` (`contents: write`): creates a **draft** release for the tag with `gh release create --draft`, and
     passes its ID on.
  3. `build` (`contents: write`): a matrix of `windows-latest` and `ubuntu-22.04` with `max-parallel: 1`, so the two
     uploads of `latest.json` never race. It builds with `tauri-apps/tauri-action`, pinned by SHA, with the
     `releaseId` from `draft`, `releaseDraft: true` and `includeUpdaterJson: true`. The two signing secrets are set
     only in the environment of the build step, not of the job.
  4. `verify` (read only): checks that the draft has every expected file, a `.sig` for each update package, and a
     `latest.json` with both platforms.
- **No cache.** The release jobs restore no cache: CI caches can be written by pull request runs, and a poisoned cache
  must not reach a signed release.
- **Concurrency:** one run for each tag; a second push of the same tag waits.
- **By hand:** the maintainer pushes the tag, checks the draft, publishes it, and writes the v3.0.0 notes. The
  version becomes `3.0.0` in `Cargo.toml` (today `0.0.0`) as part of the release task. The notes of the v2.0.0
  release get a link to the new app and to the import guide, also by hand.

## Consequences

- Windows users see a SmartScreen warning on the first install. Updates through the updater normally do not show it again,
  because the app starts the installer itself.
- A script in the page cannot install anything. The most it can do is call `updates_check()`, which installs only
  after the user picks **Install** in a native dialog, and only a package signed with the project's key.
- A deb install gets the question but must update by hand.
- An update ends the running sessions and starts new ones after the restart: the time is kept, split in two.
- The signing key is a long-lived secret. Losing it breaks updates for every installed copy; leaking it lets someone
  who also controls the release (or the network path, which TLS protects) ship an update.

[ADR 0014]: 0014-file-paths-from-native-pickers.md
[ADR 0028]: 0028-save-snapshots-and-restore.md
[ADR 0030]: 0030-the-backups-root-and-moving-it.md
[ADR 0033]: 0033-external-links-through-fixed-link-ids.md
