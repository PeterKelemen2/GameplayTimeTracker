# 0041: The M5 web UI: shared `@gtt/ui` parts, account and admin pages, tokens kept out of the address bar, and generated API types

**Status:** Accepted (2026-12-17)

## Context

M5 gives the cloud server its first real web UI: login, profile and admin user management
([roadmap](../roadmap.md#m5-cloud-foundation)). Until now `apps/cloud-web` is only a placeholder page. The desktop UI
already has a router, theme tokens, icons, the raw HTML check ([ADR 0011]) and base components. Open points: which
parts the two apps share, which pages M5 has, how the page handles the setup and invite tokens, how it passes the CSRF
check ([ADR 0038]), and where its API types come from.

Items marked (lead) were decided by the lead engineer during the M5 implementation planning, with the reason. The
other items were decided by the project owner or come from the docs.

## Decision

### Shared code

- The web UI uses `@gtt/ui`: the router (with `browserHistory()`), the theme tokens and CSS, the icons and the raw
  HTML check.
- A component that `apps/desktop` already has (a button, a dialog, a form field) moves into `@gtt/ui`, and both apps
  use it, only when the move is clean. Otherwise the web UI gets a minimal component of its own.

### Pages

| Page                   | What it holds                                                                              |
|------------------------|--------------------------------------------------------------------------------------------|
| Setup                  | The first admin: email, username, password. Reached through `/setup?token=…`               |
| Login                  | Email and password                                                                         |
| Register               | Open mode, and invite redemption through `/invite?token=…`                                 |
| Change password        | The forced change while `must_change_password` is set                                      |
| Profile                | Display name, password change, the active web sessions with **Revoke**                     |
| Admin: users           | Create, disable and enable, role, password reset                                           |
| Admin: invites         | Create (role, lifetime), list, revoke. The new link is shown once                          |
| Admin: registration    | The registration mode                                                                      |

- When `server-info.tls` is `false`, every page shows a persistent banner: passwords and session cookies travel
  unencrypted ([ADR 0003]).

### Tokens in the address

- The setup and invite pages read the token from `location.search` on load, and remove it at once with
  `history.replaceState`. The token stays in memory only, and is sent only in a POST body.

### Requests

- (lead) Every mutating `fetch` sends `X-GTT-CSRF: 1` and `credentials: 'same-origin'`. The browser sets `Origin`.
  Reason: this is exactly what the server's CSRF check ([ADR 0038]) needs, and the cookie never goes to another
  origin.

### API types

- (lead) The API types are generated with `specta` into `apps/cloud-web/src/api/bindings.ts`. A test fails when the
  file is stale, the same pattern as the desktop bindings. Reason: the request and response shapes have one source,
  the Rust types, and a change on one side cannot drift from the other unnoticed.

### Router guard

- (lead) One `beforeEach` guard: a visitor who is not logged in goes to the login page (or to setup while
  `server-info.setup_required` is `true`); a user with `must_change_password` goes to the change-password page; the
  admin pages need `users.manage`. Reason: the UI shows only what the user can do. It is a convenience only; the
  server enforces every rule.

## Consequences

- Both apps look and behave alike, and a fix to a shared component helps both. A component that is hard to share stays
  duplicated for now.
- A setup or invite token does not stay in the address bar, the history or a `Referer` header.
- A stale `bindings.ts` fails CI, so the web UI never calls the API with a shape that the server does not have.
- The admin pages of M5 cover users, invites and the registration mode only. Storage, quotas, save access, the audit
  log view, the SGDB status and the catalog merge come with M7 and M8.

[ADR 0003]: 0003-plain-http-allowed.md
[ADR 0011]: 0011-raw-html-check-in-vue-compiler.md
[ADR 0038]: 0038-web-sessions-csrf-and-permission-checks.md
