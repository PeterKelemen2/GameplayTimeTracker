# Gameplay Time Tracker: rewrite documentation

This folder describes the rewrite of Gameplay Time Tracker (GTT). The last release of the old app is `v2.0.0`, a
Windows-only WPF app. The rewrite replaces it with two products:

- **GTT Desktop**: a Tauri app for Windows and Linux. It tracks playtime, launches games, backs up save files
  locally, and can be themed in detail. It works fully offline.
- **GTT Cloud**: an optional self-hosted server, shipped as a Docker image. It syncs sessions and save backups
  for desktop clients, has its own web UI, shows what other users play, and proxies SteamGridDB.

## Reading order

| Document                                                     | What it covers                                                                                    |
|--------------------------------------------------------------|---------------------------------------------------------------------------------------------------|
| [architecture/overview.md](architecture/overview.md)         | System context, repository layout, stack, cross-cutting conventions                               |
| [architecture/desktop.md](architecture/desktop.md)           | Desktop core: tracking, sessions, stats, launcher, assets, themes, export, import, backups        |
| [architecture/frontend.md](architecture/frontend.md)         | Vue conventions: router, icons, theming, layouts, settings, game, stats and import pages, the cloud web UI, tooling |
| [architecture/cloud.md](architecture/cloud.md)               | Cloud server: HTTP surface, hardening, auth, RBAC, deployment; storage, game identity, presence    |
| [architecture/sync.md](architecture/sync.md)                 | Desktop ↔ cloud protocol: pairing, mapping, session and save sync                                 |
| [data/desktop-schema.md](data/desktop-schema.md)             | SQLite schema for the desktop app                                                                 |
| [data/cloud-schema.md](data/cloud-schema.md)                 | Postgres schema for the cloud server                                                              |
| [legacy-import.md](legacy-import.md)                         | Importing `data.json` / `settings.json` from v2.0.0                                               |
| [guides/import-from-v2.md](guides/import-from-v2.md)         | Guide for users: move from v2.0.0 to 3.0.0 and import your data                                   |
| [guides/cloud-operator.md](guides/cloud-operator.md)         | Guide for operators: run GTT Cloud with Docker, TLS, backups and upgrades                         |
| [release/README.md](release/README.md)                       | Release checklist for the maintainer, with the release notes of 3.0.0 and the v2.0.0 notice       |
| [proton-wine-investigation.md](proton-wine-investigation.md) | How Wine and Proton games look to the tracker on Linux (M1 gate)                                  |
| [decisions/](decisions/README.md)                            | Architecture decision records (ADRs)                                                              |
| [roadmap.md](roadmap.md)                                     | Milestones, in build order                                                                        |
| [open-questions.md](open-questions.md)                       | Decisions not yet made                                                                            |

## Status

The rewrite is being built in milestones. [roadmap.md](roadmap.md) says which are done. These documents describe
the design, and they are updated with the code: where a section names a later milestone, that part is not built yet.

## Branches and tags

| Ref                            | Contents                                                        |
|--------------------------------|-----------------------------------------------------------------|
| `rewrite`                      | This rewrite. It becomes `main` and the default branch at 3.0.0. |
| `legacy/v2`                    | The C# / WPF code at v2.0.0 (formerly `rework`). Current default branch. |
| `legacy/v1`                    | The C# / WPF code at v1.3.5 (formerly `master`)                  |
| tags `v1.0.0` – `v2.0.0`       | Exact code of each old release                                  |
| tag `archive/dev-rewrite-attempt` | Abandoned .NET rewrite attempt (formerly the `dev` branch)   |
| tag `archive/test-branch`      | Experiments on top of v1.3.5 (formerly `test_branch`)           |

## Document conventions

- "Must" marks a requirement. "Should" marks a strong default that can change with a reason. Record the
  reason as an ADR.
- Schemas use [DBML](https://dbml.dbdiagram.io/docs/), the same notation as the original plan, so they paste
  into dbdiagram.io.
- When a decision changes, update the document and add or supersede an ADR. Do not leave the old text in
  place with "UPDATE:" notes.
