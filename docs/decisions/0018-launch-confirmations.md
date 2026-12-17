# 0018: Launch confirmations

**Status:** Accepted (2026-12-16)

## Context

[ADR 0014] treats the webview as possibly hostile. A script in the page can call every IPC command of the main
window, and that includes `launch_configs_create` and `launch_configs_update`. It can therefore store any launch
config: a target path, arguments, a working directory, or a URI. The user later clicks **Play**, and the launcher
(M2) starts what is stored. Without a check of its own, an XSS in the UI becomes code execution on the user's PC on
the next click.

ADR 0014 settled the outline: the launcher checks every stored config again at launch time, runs nothing through a
shell, opens URIs only for allowed schemes, and asks in a native dialog before it starts a new or changed program or
an unknown scheme. The confirmation is stored as a hash that the page cannot set. That ADR left open which configs
start confirmed, how the hash is built, which schemes are allowed, and how arguments are split. The launcher package
needs those answers.

## Decision

### What needs a confirmation

| Launch config                                                 | At Play                                        |
|---------------------------------------------------------------|------------------------------------------------|
| `executable`, stored hash matches the current fields          | Starts without asking                          |
| `executable`, no hash or a hash for other fields              | Native confirmation, then starts               |
| `uri`, a launcher's strict game start (see below)             | Opens without asking                           |
| `uri`, scheme on the refused list                             | Refused (`launcher.scheme_refused`), never asks|
| `uri`, any other URI, hash matches                            | Opens without asking                           |
| `uri`, any other URI, no matching hash                        | Native confirmation, then opens                |

- The dialog is a native message dialog from `tauri-plugin-dialog`, opened from Rust and modal to the main window.
  The page has no `dialog:*` permission, so it can neither show nor answer it.
- It shows the full program path, the arguments as typed and the working directory (or the full URI and its
  scheme), and after them the game and the launch config's name, each on its own labelled line. The core has refused
  control characters, line breaks and bidi controls in all of them, so a value cannot start a line of its own or
  reorder the text. The names come from the page with fewer rules (runs of spaces are allowed), so the dialog shows
  every run of white space in a name as one space, and puts the names last: a name can neither push a fake field
  into view nor push the real fields out of it. A value longer than 600 characters is cut, and the dialog says how
  much is left out.
- The approve button is **Start**. Only that exact answer approves; closing the dialog or any other answer declines.
- After an approval the core stores the hash, but only if the row still has the fields the user saw. What starts is
  what the user saw, even if the page changed the row while the dialog was open. The change then stays unconfirmed.
- A declined confirmation returns the outcome `declined`, which is not an error. The UI shows nothing.
- Only one confirmation is open at a time. A launch that would need a second one returns `declined` without a
  dialog, so a script cannot stack dialogs or race the user's click. The confirmation shares the shell's one
  native-dialog slot with the pickers and the import confirmations
  ([desktop.md § Webview hardening](../architecture/desktop.md#webview-hardening)): while any of them is open, a
  launch that needs a confirmation is `declined` too.

### Which configs start confirmed

- **A config that Rust creates from a native pick starts confirmed.** Today that is the default config of
  `games_add_via_picker` (`Games::create_from_path`). The user chose the file in a native dialog that the page cannot
  drive or fill, so what it starts is what the user chose. Asking again on the first Play would teach the user to
  click through the dialog.
- **Locate…** picks only the program. The arguments and the working directory stay as they were, and the page may
  have written them. The located config is therefore confirmed only when it was confirmed before (the user approved
  those arguments), or when it is exactly what picking the program would give: no arguments, and a working directory
  that is empty or the new program's folder. Otherwise the next Play asks.
- **A picked shortcut** follows the same rule: the user picked the shortcut, but saw neither its arguments nor its
  working directory. Its config starts confirmed only when it is exactly what picking its program would give: the
  game's own program (no wrapper), no arguments, and a working directory that is empty or the program's folder. A
  shortcut with arguments, another working directory, a wrapper or a URI starts unconfirmed ([ADR 0019]). Whether
  the program is "the game's own" decides only the default matchers, not the confirmation: `python3 -c '…'`,
  `nohup sh -c …` or `msiexec /i http://…` are each a program that no wrapper list names, and the arguments are what
  they run. Both rules are one function in the core.
- **A config created or changed over IPC starts unconfirmed.** `launch_configs_create` stores no hash, and every
  `launch_configs_update` that changes anything clears it, even a rename. The stored hash is also compared with the
  current fields at launch, so a row changed in any other way (an import, a bug, a hand edit) never matches.

### The hash

`confirmed_hash` (BLOB, 32 bytes, `NULL` = not confirmed) is SHA-256 over:

```text
text("gtt.launch-confirmation.v1")
text(kind)                     -- "executable" or "uri"
text(target)
optional(launch_arguments)
optional(working_directory)

text(s)      = be64(byte length of s) ‖ UTF-8 bytes of s
optional(s)  = 0x00 for none, or 0x01 ‖ text(s)
```

Every field is length-prefixed, and an optional field has a presence byte, so no two different configs encode to
the same bytes: a target that ends in what looks like arguments differs from a shorter target with those arguments,
and "no arguments" differs from "empty arguments". The hash is over the fields as stored, without the default
working directory filled in. It is not secret; it only has to be impossible for the page to write. No IPC command
reads or writes it, and `LaunchConfig` over IPC does not carry it.

### Game launcher URIs

A URI opens without asking only when the whole URI is a game launcher's strict "start or show this game" form:

| Scheme                   | Opens without asking                                                         |
|--------------------------|------------------------------------------------------------------------------|
| `steam`                  | `steam://rungameid/<n>`, `steam://run/<n>`                                   |
| `heroic`                 | `heroic://launch/<legendary, gog, nile or sideload>/<app>`                   |
| `lutris`                 | `lutris:rungameid/<n>`, `lutris:rungame/<slug>`                              |
| `itch`                   | `itch://caves/<cave id>/launch`                                              |
| `uplay`                  | `uplay://launch/<n>`, `uplay://launch/<n>/0`                                 |
| `goggalaxy`              | `goggalaxy://openGameView/<n>`                                               |
| `battlenet`              | `battlenet://<game code>`                                                    |
| `amazon-games`           | `amazon-games://play/<id>`                                                   |
| `com.epicgames.launcher`, `origin2`, `origin` | none: always ask                                        |

- `<n>` is 1 to 20 ASCII digits. `<app>` and `<id>` are 1 to 128 of `A-Z a-z 0-9 . _ -`, starting with a letter or
  digit; `<slug>` the same in lower case without `.` and `_`; a cave ID is hex digits and `-`; a game code is 1 to 16
  letters and digits. No ID set has `/`, `?`, `#`, `%` or white space, so nothing can follow the ID.
- The URI must be ASCII. The scheme ignores case; the rest must be as written above. There is no query, fragment,
  percent-encoding or extra path segment.
- Epic needs a query (`?action=launch`) and its IDs hold percent-encoded colons; EA and Origin offer IDs have no
  documented fixed form. They cannot be pinned this strictly, so they always ask.
- Every other URI of these schemes asks, like an unknown scheme, with its own reason in the dialog ("does more than
  start a game by its ID").

Trusting the whole scheme, on the grounds that each one "starts or shows a game in its own launcher, with its own
checks", is not safe: the schemes carry much more than game starts. `steam://openurl/https://…` opens any web page, which gives a hostile page a silent network channel
(`launcher_launch` needs no user gesture); `steam://run/<id>//<args>` passes arguments to the game; other commands
install, validate or drive the client. The launcher behind a scheme checks none of that for us.

Rockstar and Xbox URIs are left out: their schemes are not stable or documented enough to trust without a question.

Refused even with a confirmation: `javascript`, `vbscript`, `data`, `file`, `smb`, `ms-msdt`, `search-ms`, `search`,
`ms-officecmd`, `ms-word`, `ms-excel`, `ms-powerpoint`, `ms-appinstaller`, `hcp`, `ms-its`, `its`, `mk`, `shell`,
`jar`. They run code, open local or network files (an SMB connection sends the user's NetNTLM hash), or have a record
of remote code execution. No game launcher needs them.

Every other scheme, including `http` and `https`, asks once for each launch config. Schemes compare without regard
to ASCII case.

### Argument splitting

Arguments are stored as typed and split at launch, into an argument vector that goes to the program without a shell:

- **Windows:** the rules of the Microsoft C runtime (Visual C++ 2008 and later), which most programs use and which
  `CommandLineToArgvW` shares except for `""` inside quotes. Spaces and tabs separate; `"` quotes; `2n` backslashes
  before a `"` give `n` backslashes and a quote, `2n + 1` give `n` backslashes and a literal `"`; other backslashes are
  literal; inside quotes `""` is a literal `"`; an unclosed quote ends at the end. The standard library quotes each
  argument again, so the program gets the same vector.
- **Linux:** POSIX shell words without expansion. Spaces, tabs and newlines separate; `'…'` is literal; in `"…"` a
  backslash escapes only `$`, `` ` ``, `"`, `\` and newline; outside quotes a backslash escapes the next character.
  An unclosed quote or a trailing backslash is `launcher.invalid_config`. `$VAR`, `~`, globs, `;`, `|`, `>`, `#` and
  backticks are ordinary characters.

Both are pure functions compiled on every platform, so the tests of the Windows rules run on Linux too.

### Detached start

- **Linux:** the program starts in a new session (`setsid`), with standard input and output on `/dev/null`, and
  every inherited descriptor above 2 marked close-on-exec. A thread waits for it, so it does not stay a zombie while
  GTT runs; if GTT exits first, init adopts it. A URI goes to `xdg-open` as its only argument.
- **Windows:** a new process group, the default error mode, and a breakaway from GTT's job object when the job
  allows it. Standard handles are null and no other handle is inherited. A URI goes to `ShellExecuteW` as the file,
  with no parameters.

Closing GTT does not end the game on either platform.

## Consequences

- A hostile page can still store a launch config, but it cannot start a new or changed program, or any URI other than
  a launcher's strict game start, without the user approving it in a system dialog that shows exactly what starts.
  It cannot open a refused scheme at all. The most it can do silently is start or show a game by its ID in a game
  launcher.
- An Epic, EA or Origin URI asks once for each launch config, and so does a Steam shortcut with options
  (`steam://run/<id>//-windowed`).
- Games added with the picker start on the first Play without a question, as in v2, and so do games from a shortcut
  to just the program. A shortcut with arguments asks once.
- A user who edits a config (even its name) is asked once on the next Play. This is the price of a simple rule.
- A Windows `.exe` picked on Linux (a Wine or Proton game) has no execute bit and fails with
  `launcher.not_executable`. It starts through its launcher's URI instead, until Wine launching is designed.
- Changing the hash encoding voids every stored confirmation: the version tag exists to make that a deliberate step.
- `launcher.target_missing` carries `launch_config_id` and `game_id` in its details, so the **Locate…** flow can
  build on it.

[ADR 0014]: 0014-file-paths-from-native-pickers.md
[ADR 0019]: 0019-shortcut-import.md
