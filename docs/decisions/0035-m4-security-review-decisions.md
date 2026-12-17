# 0035: The M4 security review: resolved save paths, a dialog for stricter retention, and signing in a job of its own

**Status:** Accepted (2026-12-17)

## Context

A security review of the whole M4 diff found no way for the page or an import file to write outside a save folder
through a link, and no way to skip a native dialog. It found these gaps:

- The release build ran `tauri build`, and with it every cargo build script, proc macro and Vite plugin, in a step that
  had the updater key, its password and a `contents: write` token. GitHub sends every secret that a job references to
  the runner when the job starts, so the boundary of [ADR 0034] "only in the build step" protects little.
- The save path check of [ADR 0028] compares text. On Windows, `…\Documents.` (a trailing dot), `C:\ ` (a trailing
  space) and `…\DOCUME~1` (an 8.3 short name) pass the check but open a refused folder. On both platforms, a link in a
  parent folder (Wine's `dosdevices/z:` points at `/`) can make an allowed path resolve to the home folder. An import
  could set such a path, with auto snapshots and narrow globs that copy secrets into the backups.
- The page could wipe a game's snapshot history without a dialog: set `keep_last` to 1 in both policies, then make a
  snapshot. The rule "the newest snapshot is never deleted" protects nothing when the page makes the newest one.
- A restore opened the save folder again after the dialog, so a parent folder swapped for a junction while the dialog
  was open could redirect the writes. GC, the blob store and the root move worked by path.
- The page could show the update question again at once after **Later**.
- The import review cut a program line in the middle of the whole line, so long arguments could hide the start of the
  arguments.
- Windows treated every reparse point as a link, so OneDrive placeholders in a save folder would be refused.
- The updater chose deb or AppImage from `$APPIMAGE`, which a parent process can set.

## Decision

### Release signing

The release workflow has five jobs:

1. `check`: the tag is `v` plus the app version.
2. `build`: `contents: read`, no secret referenced in the job, no cache. It builds with updater artifacts off
   (`tauri.ci.conf.json`) and uploads the bundles as workflow artifacts.
3. `sign`: in the GitHub environment `release`, with a required reviewer and the two secrets as environment secrets.
   No checkout and no project code. It installs `@tauri-apps/cli` at a pinned version from tarballs with pinned SHA-256
   sums, with `--ignore-scripts`, and runs `tauri signer sign --app-version <version>` on the NSIS installer and the
   AppImage. The key is only in that step's environment.
4. `publish`: `contents: write`, no secret, no project code. It builds `latest.json` with `jq` and creates the draft
   release with every file.
5. `verify`: checks the files of the draft, the URLs and signatures in `latest.json`, and that each signature's
   trusted comment holds `version:<version>`.

`plugins.updater.requireSignedVersion` stays `true`: each signature is bound to its version, so an older signed
package cannot be served as a newer one. A tag ruleset for `v3.*` limits who can push a release tag. This replaces the
`draft` and `build` jobs of [ADR 0034] § The release workflow; the rest of [ADR 0034] stands.

### Save paths are checked as text and as resolved paths

- With the Windows rules, a path segment that ends in a dot or a space, or that has the shape of an 8.3 short name
  (`~` and digits in the base name), is invalid. Such a folder can still be picked by its long name.
- The full save path check of [ADR 0028] runs on the text, and, when the folder exists, also on its canonical form
  (links resolved, `\\?\` removed), compared with the known folders, the data folder and the backups root, which are
  also resolved. It runs at the picker, at both imports, before every snapshot and before every restore, not only an
  exact one.
- The relative path rules of the desktop are a little stricter than the cloud's: they also refuse `< > " | ? *`,
  `COM0` and `LPT0`, which Windows cannot store. The walk skips such files as `invalid_path`, so a snapshot made on
  Linux never stops half way when it is restored on Windows. The walk skips `*.gtt-restore.tmp` files, the leftovers
  of a restore that crashed, without listing them.

### Stricter retention asks first

`backups_config_update` shows a native confirmation (approve **Change**) when the new retention policy could delete a
snapshot that the old one keeps. A pure function over the old and the new policy decides it: a lower limit, a new
limit with `and`, a limit removed from two limits joined by `or`, or `or` changed to `and`. The dialog says which
policy changes and how many snapshots it deletes now. The command returns `updated` or `declined`. Other changes need
no dialog. An import changes configs only through its review ([ADR 0031]).

### Handles, not paths

- A restore keeps the handle of the save folder (or of its parent, when the folder is created) from the plan to the
  last write. After the dialog, before the pre-restore snapshot and before the first write, it checks the handle's real
  path again, and refuses a change with `backups.unsafe_path`. The dialog names the resolved folder when it differs
  from the stored one.
- GC, the folders of the blob store, the undo of a root move and the delete of the old blobs work through folder
  handles that never follow a link. The root itself is opened by path, because the user chose it.
- A private ACL for a backups root on a Windows drive that other users can write to is an
  [open question](../open-questions.md).

### Smaller points

- After an update question that was not approved, `updates_check` from the page asks nothing for 10 minutes and
  returns `declined`. The check at start is not limited.
- The import review shows a program's arguments on a line of their own, and cuts the target and the arguments
  separately.
- On Windows, only name-surrogate reparse points (bit 29 of the tag: symbolic links, junctions) are links. Other
  reparse points, such as cloud-file placeholders, deduplicated or compressed files, are plain files and folders.
- The updater takes the install kind from the compiled bundle type, not from the environment. A build with no bundle
  type gets the releases page.

## Consequences

- A compromised build dependency can no longer read the updater key or write to the repository during a release. The
  maintainer approves each signing run.
- A save path that only looks allowed, through a dot, a space, a short name or a link, is refused at every step that
  reads or writes it.
- A script in the page cannot make retention delete a snapshot that the user's policy keeps without a native dialog.
- A game whose save folder name really ends in `~` and digits cannot use that spelling; the user picks the long name.
- A save folder under OneDrive works. Reading a placeholder may make OneDrive download the file.

[ADR 0028]: 0028-save-snapshots-and-restore.md
[ADR 0031]: 0031-export-format-version-2-and-the-import-review.md
[ADR 0034]: 0034-installers-updater-and-release-workflow.md
