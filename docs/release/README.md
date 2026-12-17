# Release checklist (maintainer)

This page lists the steps to release a desktop version. The rules are in
[ADR 0034](../decisions/0034-installers-updater-and-release-workflow.md) and
[ADR 0035](../decisions/0035-m4-security-review-decisions.md). The steps below use 3.0.0 as the example.

The texts for the release are in this folder:

- [v3.0.0.md](v3.0.0.md): the notes of the 3.0.0 release
- [v2.0.0-notes-addition.md](v2.0.0-notes-addition.md): the notice for the top of the v2.0.0 release notes

The user guide for the import is [import-from-v2.md](../guides/import-from-v2.md).

## One-time setup on GitHub

1. Create the environment `release` (**Settings → Environments**):
   - Add yourself as a **required reviewer**.
   - Allow deployments from **selected tags** only, with the pattern `v3.*`.
2. Add the two secrets to that environment as **environment secrets**:
   - `TAURI_SIGNING_PRIVATE_KEY`: the contents of the private key file
   - `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`: its password

   Do not add them as repository secrets. If repository secrets with these names exist, delete them.
3. Add a tag ruleset for `v3.*` (**Settings → Rules → Rulesets**, target: tags). Only you may create, update or
   delete these tags. Block force pushes.

## Before the tag

1. Make sure CI is green on the commit that you will tag.
2. Check that the version is the same in two places (3.0.0 is already set):
   - `version` in `[workspace.package]` of the root `Cargo.toml`
   - `version` in `apps/desktop/package.json`

   For a later version, change both and commit the changed `Cargo.lock` with them.
3. Check that the environment `release` and its two secrets exist (see the one-time setup).
4. Check that `plugins.updater.pubkey` in `apps/desktop/src-tauri/tauri.conf.json` is the public key
   of that private key.
5. Check that `docs/guides/import-from-v2.md` and `docs/release/v3.0.0.md` are in the commit that you tag.
   The app has a fixed link (the link ID `import_guide`) to the guide at the tag `v3.0.0`, and the notes of
   v2.0.0 link to it too.

## Build

1. Push the tag: `git tag v3.0.0` and `git push origin v3.0.0`.
2. Open the run of `.github/workflows/release.yml` in the **Actions** tab. Its jobs:
   - `check` fails if the tag is not `v` plus the version in `Cargo.toml`.
   - `build` builds the installers on Windows and Linux. It has no secret and no write access.
   - `sign` waits for your approval. Approve it in the run. It signs the setup `.exe` and the AppImage, bound to the
     version, and runs no code of the project.
   - `publish` makes `latest.json` and the **draft** release with every file.
   - `verify` checks the files of the draft and the version in each signature.
3. If the run fails, read the log. Delete the draft release and the tag. Fix the problem. Tag again.

## Check the draft

The draft must have these files:

- the Windows `*-setup.exe` and its `.sig`
- the Linux `*.AppImage` and its `.sig`
- the Linux `*.deb`
- `latest.json`, with an entry for Windows and one for Linux

## Publish

1. Paste `docs/release/v3.0.0.md` into the notes of the draft. The workflow sets the title
   "Gameplay Time Tracker 3.0.0"; keep it or change it.
2. Do not tick "pre-release". A pre-release is never the "latest" release.
3. Publish the release.
4. Check that v3.0.0 has the "Latest" badge.
   Check that `https://github.com/PeterKelemen2/GameplayTimeTracker/releases/latest/download/latest.json` opens.
5. Edit the notes of the v2.0.0 release. Add the text of `docs/release/v2.0.0-notes-addition.md` at the top.

## After the release

- Make the rewrite the default branch, and remove the "not released yet" note from the root `README.md`.
  See "Branches and tags" in [docs/README.md](../README.md).

## Rules

- The workflow starts only on a pushed tag that matches `v3.*`. It has no manual trigger. For a 4.x release, change
  the pattern in `release.yml`, in the environment and in the tag ruleset.
- The updater reads `releases/latest/download/latest.json`. GitHub's "latest" release is the newest published release
  that is not a draft and not a pre-release. So publishing 3.0.0 makes it the latest.
- Never mark a v2 release as the latest again. The v2 releases have no `latest.json`. Installed copies of 3.x
  then see no update.
- Keep a copy of the private updater key offline, and keep its password. If you lose the key, installed copies can never
  update again. Users must then install a new version by hand.
- Never commit the private key or print it in a log.
- When you change the version of `@tauri-apps/cli`, update `CLI_VERSION` and the two SHA-256 sums in the `sign` job
  of `release.yml`. The job checks the downloaded signer against them.
