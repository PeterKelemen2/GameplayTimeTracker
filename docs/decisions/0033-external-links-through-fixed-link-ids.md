# 0033: External links: the page sends a link ID, and Rust opens the fixed address for it

**Status:** Accepted (2026-12-17), amended by [ADR 0044](0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md)

## Context

Until M4 the app had no way to open a web address in the system browser
([desktop.md § Webview hardening](../architecture/desktop.md#webview-hardening)). The error for data that is not in
the v2.0.0 format (`legacy.unsupported_version`) shows the v2.0.0 release address as text that the user copies. M4
needs links: the v2.0.0 release, the import guide, and the releases page for the updater on a deb install
([ADR 0034]).

The usual way is the opener plugin with an `opener:allow-open-url` permission for the page. That lets a script in the
page open any address, or any address that matches a scope. An address of the script's choice is a channel out: it
can carry data in its query, and the browser opens it with the user's cookies. A scheme other than `https` can start
a program ([ADR 0018] lists the dangerous ones).

## Decision

- **The page sends an ID, not an address.** `links_open(link)` takes one value of a string enum, generated into the
  TypeScript bindings by `tauri-specta`:

  | `link`         | Address                                                                                           |
  |----------------|---------------------------------------------------------------------------------------------------|
  | `release_v2`   | `https://github.com/PeterKelemen2/GameplayTimeTracker/releases/tag/v2.0.0`                        |
  | `import_guide` | `https://github.com/PeterKelemen2/GameplayTimeTracker/blob/v3.0.0/docs/guides/import-from-v2.md`  |
  | `releases`     | `https://github.com/PeterKelemen2/GameplayTimeTracker/releases`                                   |

  Any other value fails to deserialize, before the command runs.
- **The table is in Rust**, in one place, as constants. A test checks that each address parses, uses `https`, has the
  host `github.com`, no user info, no port, no query and no fragment. Adding a link is a code change with review.
- **Rust opens it** with `tauri-plugin-opener`'s `open_url`, called from Rust. The main window's capability grants no
  `opener:*` permission. A test fails when `capabilities/main.json` names one, as it does for `dialog:*` and
  `autostart:*`.
- **Rate limit.** At most one open each second, and at most 10 in any 10 minutes. A call over the limit opens nothing
  and returns `false`; a call that opens returns `true`. A script can therefore not flood the browser with tabs. The
  limit is in memory and resets when the app starts.
- A failure of the OS to open the address is `links.open_failed`. Its message has no address.
- **The v2.0.0 error.** `legacy.unsupported_version` keeps `release_url` in its details, so the page can still show
  the address as text. The page also shows a button that calls `links_open("release_v2")`. The page never makes a link
  from the details.
- The webview still never navigates to a remote address, and the shell still refuses `window.open` and
  `target="_blank"`.
- The import guide is a page of the repository at the `v3.0.0` tag. The release task writes it.

## Consequences

- A script in the page can open only the three fixed GitHub pages, at most once a second. It cannot choose an
  address, a query or a scheme.
- Each new link needs a new enum value and a release. That is acceptable for a desktop app with a handful of links.
- The `import_guide` address works once the `v3.0.0` tag exists. Before that, a development build opens a page that
  does not exist yet.

[ADR 0018]: 0018-launch-confirmations.md
[ADR 0034]: 0034-installers-updater-and-release-workflow.md
