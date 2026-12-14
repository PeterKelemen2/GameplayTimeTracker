# 0002: Monorepo; the C# code is removed from the rewrite branch

**Status:** Accepted (2026-12-14)

## Context

The rewrite shares a lot between its parts:

- Rust types, shared by the desktop and the cloud sync API
- the SGDB client
- Vue code: router, icons, theme engine

The old WPF code is not reused.

## Decision

- Use one repository with a Cargo workspace (`crates/`, `apps/desktop/src-tauri`) and a pnpm workspace (`apps/`,
  `packages/`).
- The `rewrite` branch starts from the v2.0.0 code (then called `rework`, now `legacy/v2`) with the C# project
  deleted. The old code stays available through the `v2.0.0` tag and the `legacy/v1` and `legacy/v2` branches.

## Consequences

- A change to a protocol type updates the server and the client in one commit.
- CI must build per path, so that a docs-only change does not build Tauri for two operating systems.
- Desktop and cloud have separate version numbers, so release tags need prefixes: `desktop-v3.0.0`, `cloud-v1.0.0`.
