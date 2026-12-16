# 0014: Files the user picks come from native pickers in Rust, not from the webview

**Status:** Accepted (2026-12-15)

## Context

[desktop.md § Webview hardening](../architecture/desktop.md#webview-hardening) treats the webview as possibly hostile:
an XSS there can call every IPC command the main window has. The M1 security review found two problems with
commands that take a file path from the webview:

- On Windows, a UNC path such as `\\attacker.example\share\a.exe` is "absolute". Checking that it exists makes Windows
  resolve the host and open an SMB or WebDAV connection. That sends the user's NetNTLM hash to the attacker, and the
  host name can carry data out. It is the only network channel a hostile page has past the CSP and the navigation
  lock. A path to an unreachable host also holds a blocking thread until the SMB timeout.
- The dialog plugin's JS `open()` (permission `dialog:allow-open`) accepts a `defaultPath` from the page, and the
  plugin touches that path before the user does anything.

A launch config is also a path or a URI that M2's launcher will run. A script that runs once could plant one that the
user later starts by clicking Play.

## Decision

- **Picked files.** A command that needs a file the user chooses opens the native picker itself, from Rust, with
  options the page cannot set. It takes no path argument. In M1 this is `games_add_via_picker`, which replaces
  `games_create_from_path`. M2's `assets_set_custom_via_picker` and the launcher's **Locate…** follow the same rule.
- **No dialog permission in the webview.** The main window's capability does not grant `dialog:*`. Drag and drop of
  files into the window is off, because Tauri sends the dropped paths to the page.
- **Typed paths.** Values the user types into a form still come over IPC: a launch config's target and working
  directory, and an `exe_path` matcher. The core checks them as text and never touches the file system to do it:
  - the path is absolute
  - on Windows: no UNC or device path (anything that starts with `\\` or `//`), no `:` after the drive (alternate
    data streams), and an executable target ends in `.exe`
  - no control or Unicode format characters (bidi overrides, zero-width characters)
- **Launch time (M2).** The launcher trusts no stored launch config:
  - It checks the target again: a regular file, `.exe` on Windows or executable on Linux, no UNC.
  - It spawns executables with an argument vector, never through a shell. It opens a URI through the OS without
    asking only when the whole URI is a game launcher's "start this game" form
    ([ADR 0018](0018-launch-confirmations.md)).
  - Any other URI, and an executable target that changed since its last confirmed launch, needs a confirmation in
    a **native** dialog opened from Rust. It shows the full target, arguments and working directory.
  - The core stores the confirmation as a hash of (kind, target, arguments, working directory). It cannot be set over
    IPC, and any change to the config voids it.

## Consequences

- The user cannot paste a path to add a game. The picker is the only way, which is what v2 did too.
- The picked path gets the same text checks as a typed one. On Windows, a game on a network share
  (`\\nas\games\x.exe`) therefore cannot be added. A mapped drive letter works.
- A hostile page cannot make the app touch a path of its choice. It can still store a typed launch target, but M2
  will not run a new or changed one without a native confirmation.
- Every future command that reads a user file must open its own picker. A command that accepts a path from the page
  needs a new ADR.
