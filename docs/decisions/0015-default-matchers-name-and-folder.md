# 0015: A game added from an exe matches on its file name and its folder; Wine paths come from `argv[0]`

**Status:** Accepted (2026-12-16). Amended by [ADR 0016](0016-most-specific-matcher-wins.md): the order of
the matches, and the default for a folder that another game already has.

## Context

The [Proton and Wine investigation](../proton-wine-investigation.md) is the gate before M2. It ran eight test cases
(plain Wine, Steam with Proton, Heroic with Proton and with Wine, Lutris with two Wine versions) and two tests of the
GTT tracker itself. Today `create_from_path` gives a new game one matcher: `exe_name` with the file name of the picked
exe. The tracker compares it with the file names of `/proc/<pid>/exe` and `argv[0]`. The results:

- **`exe_name` works for every Wine and Proton game.** The exe of the process is the Wine loader, but the file name of
  `argv[0]` is the game's exe. GTT tracked NFSU2 under Heroic and GE-Proton to within 0.5 s.
- **The picked exe is often not the game.** The exe that AC Revelations starts runs for 1 s to 2 s, starts Ubisoft
  Connect and stops. Ubisoft Connect then starts `ACRSP.exe` from the same folder. With the default matcher, GTT
  recorded no session at all. Cyberpunk 2077 does the same with `REDprelauncher.exe`, and its game is in `bin\x64\`
  below the folder. Unreal games have the same layout. This is not specific to Wine: the same launchers run on Windows.
- **The file name does not identify a game.** One Heroic library has three games named `SPEED2.EXE`: the original and
  two modded copies, in different folders. One `exe_name` matcher counts time for all three.
- **`exe_path` never matches a Wine game on Linux,** because it compares the full path of `/proc/<pid>/exe`, the Wine
  loader. The path of the game is only in `argv[0]`, in one of these forms:
  - a Windows path with a drive letter, with `\` or `/` (`C:\...`, `C:/...`, `S:\...`), sometimes with a `\\?\`
    prefix. `C:` is the prefix's `drive_c`. Other letters point anywhere, and Proton adds letters at launch time.
  - a Linux path, from older Wine (Wine-GE 8)
  - a file name with no folder (seen only for side processes, such as a crash reporter)
- **`cmdline_contains` on the exe name matches too much.** The Steam, Heroic and Lutris launch processes carry the
  game's path in their command lines. They start 4 s to 52 s before the game.
- **The process tree does not link a stub to its game.** The game's parent is `systemd`, `pv-adverb` or
  `lutris-wrapper`, never the stub.
- Launchers outside the game folder (Ubisoft Connect, REDlauncher) can stay open long after the game.

## Decision

### A new matcher kind: `exe_folder`

`exe_folder` matches when a path of the process (see below) is inside the folder: in the folder itself or in any folder
below it. The value is an absolute folder path. It gets the same text checks as an `exe_path` value
([ADR 0014](0014-file-paths-from-native-pickers.md)), and it counts toward the same limits. The UI calls it
"Program folder".

### Default matchers

`create_from_path` adds two matchers:

- `exe_name` with the file name of the picked exe, as before
- `exe_folder` with the folder of the picked exe

It adds no `exe_folder` matcher when the folder is too broad, and the game page says why:

- a file-system root, a drive root, or a Wine prefix's `drive_c`
- the user's home folder
- a folder inside a system folder: `/usr`, `/bin`, `/sbin`, `/lib`, `/lib64` and `/etc` on Linux, and a `windows`
  folder at the top of a drive or of a `drive_c`
- a `Program Files` or `Program Files (x86)` folder itself (a folder below it is allowed)
- a folder that contains, or is inside, the `exe_folder` value of another game

`cmdline_contains` is never added by default. Its help text says that launch processes match it too.

### Path and folder matches come first

For each process, the tracker first collects the games that match by `exe_path` or `exe_folder`. If there is at least
one, only those games count for that process, and its `exe_name` and `cmdline_contains` matches are ignored.
Otherwise the `exe_name` and `cmdline_contains` matches count, as before.

With this rule, a modded copy in its own folder counts only for its own game, although the original game's `exe_name`
also matches. When the tracker cannot read a path (a protected or elevated process on Windows, or a Wine process with
no folder in `argv[0]`), `exe_name` still matches.

### The paths of a process

`exe_path` and `exe_folder` compare their value with every path the tracker has for the process:

```mermaid
flowchart TD
    p[process] --> exe["/proc/&lt;pid&gt;/exe (Linux) or the image path (Windows)"]
    p --> a0{"argv[0] (Linux only)"}
    a0 -->|absolute Linux path| lin[use it as it is]
    a0 -->|"drive letter: X:\ or X:/, maybe with \\?\"| win[convert it]
    a0 -->|file name only| none[no path]
    win --> pre["prefix: WINEPREFIX, else STEAM_COMPAT_DATA_PATH + /pfx, else ~/.wine"]
    pre --> dos["resolve &lt;prefix&gt;/dosdevices/&lt;letter&gt;:"]
    dos --> join["append the rest, with / for \"]
```

- The tracker reads only `WINEPREFIX` and `STEAM_COMPAT_DATA_PATH` from `/proc/<pid>/environ`. It never stores or logs
  any other part of the environment.
- It does this only for processes whose `argv[0]` starts with a drive letter, and only while a path or folder matcher
  exists. The result goes into the process cache, which reads a process again when its `exe` link or `comm` changes.
  Drive letters are resolved for each new process, never stored with the game, because Proton changes them.
- A path from a drive-letter `argv[0]`, and the file name of such an `argv[0]` for `exe_name`, compare without regard
  to case, because Wine ignores case. Everything else compares exactly on Linux, as now. On Windows, all names and
  paths compare without regard to case, as now.

## Consequences

- A game whose picked exe is a stub is tracked: the folder matcher catches the stub and the game, in the same folder
  (AC Revelations) or below it (Cyberpunk 2077, Unreal games). This holds on Windows too.
- Copies of a game in different folders count separately.
- Launchers outside the game folder do not count. The time between the stub and the game, while the user is in such a
  launcher, is not playtime.
- Any program in the game folder counts as the game: crash reporters (harmless, they run with the game) and also
  settings tools that run without the game. The user can remove the folder matcher on the game page.
- New code: `MatcherKind::ExeFolder`, a migration that adds `exe_folder` to the `CHECK` list of
  `game_processes.match_kind` (SQLite rebuilds the table for this), the folder index (one hash lookup for each folder
  of a process path), the precedence rule, the `argv[0]` conversion, and the UI label and help.
- Tests: scripted-process cases for every `argv[0]` form in the investigation, a PID that changes from `wine` to the
  game, the three `SPEED2.EXE` copies, and a stub that hands over to a game in a subfolder.
- Cost on Linux: one read of `/proc/<pid>/environ` and one `readlink` for each new Wine process. Add a Linux run to
  the poll benchmark.
- Games imported from v2 get only `exe_name`, because v2 stored no path. Games added during M1 development keep their
  matchers; there are no released installs to migrate.
- A game that hangs with no window still counts as running. This ADR does not change that.
- [desktop.md § Matchers](../architecture/desktop.md#matchers) and the `match_kind` note in
  [desktop-schema.md](../data/desktop-schema.md) describe the result. The implementation is the last task of M1
  ([roadmap](../roadmap.md#m1-tracking-core)).
