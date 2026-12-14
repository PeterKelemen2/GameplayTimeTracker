# 0001: Desktop business logic runs in-process

**Status:** Accepted (2026-12-14)

## Context

The plan says the desktop client should be "just a frontend", with the business logic in a "bundled server". There
are two ways to build that with Tauri:

- a Rust core inside the Tauri process, reached through commands and events
- a separate sidecar daemon, reached over localhost HTTP or WebSocket

## Decision

All business logic lives in the `desktop-core` library crate, which has **no dependency on Tauri**. The Tauri shell
hosts it in-process and exposes it through typed commands and events (`tauri-specta`). The UI holds no business
logic. The app keeps running in the tray when its window is closed, so tracking continues.

## Consequences

- One process to ship, update and autostart. No localhost port, and no local API that needs its own authentication.
- If the UI or webview crashes, tracking stops. The heartbeat and crash recovery limit the loss to about 30 s.
- Tracking cannot run with no UI at all, for example as a system service. Because the core does not depend on Tauri,
  a later `gtt-daemon` binary can wrap the same crate, and only the IPC layer would change.
- `tauri-plugin-single-instance` is required, because a second instance would track every session twice.
