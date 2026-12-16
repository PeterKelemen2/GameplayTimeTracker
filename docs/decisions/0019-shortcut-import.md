# 0019: Shortcut import: what `.lnk`, `.url` and `.desktop` files become

**Status:** Accepted (2026-12-16)

## Context

v2 could add a game from a `.lnk` file: it took the local path from the link's `LinkInfo` and the arguments. Users
also have `.url` files (Steam, Epic and Ubisoft write them on Windows) and `.desktop` files (Steam, Heroic, Lutris
and Wine write them on Linux). [desktop.md § Launcher](../architecture/desktop.md#launcher) promises all three for M2.

Each of these files is untrusted input. The user picks it in a native picker ([ADR 0014]), but any program or
download can have written it:

- `.lnk` is a binary format with lengths and offsets that can point anywhere.
- A shortcut can point to a UNC path. Reading such a path, or an icon on it, sends the user's NetNTLM hash to the host.
- `.desktop` `Exec` has its own quoting rules. A reader that hands `Exec` to a shell runs things that a reader with
  the spec's rules does not.
- A shortcut often does not start the game itself: `steam steam://rungameid/570`, `env WINEPREFIX=… wine game.exe`,
  `flatpak run …`, `explorer.exe com.epicgames.launcher://…`. Default matchers built from `steam` or `env` would
  count every Steam session, or every process in `/usr/bin`, as the game.

## Decision

### One parser per format, in `desktop-core`

`desktop_core::shortcuts` parses bytes into one result, `Shortcut { target, icon, name }`. The parsers are pure:
they never touch the file system. The `PATH` lookup and the Windows environment variables come in through a trait,
so tests are deterministic and Linux CI tests the Windows formats too. The `.lnk` parser is hand-written over a byte
slice with checked reads (no crate): it needs only five structures of the format, and the code shows that no read
can go past the end, no input panics, and no allocation is larger than the input.

The target is one of two kinds, the same as a launch config:

- **Executable**: an absolute path, arguments, a working directory, and a **wrapper** kind when the program is not
  the game itself (`env`, Flatpak, a desktop opener, a game launcher, Wine, a tool such as `gamemoderun`, or a shell
  or runtime such as `cmd.exe` or `java`).
- **URI**: a URI for the OS to open. The launcher's allowlist and confirmation decide later whether it opens.

```mermaid
flowchart TD
    lnk[".lnk"] --> lt{"target"}
    lt -->|"EnvironmentVariableDataBlock (HasExpString),<br/>else LinkInfo local path"| lexe["Executable: target, arguments as stored,<br/>working dir"]
    lt -->|"explorer.exe or a launcher with one URI argument"| luri[URI]
    lt -->|"folder, not .exe, network only, shell item only"| refuse[refused]
    url[".url"] --> ut{"URL="}
    ut -->|"file: URL to a local .exe"| uexe["Executable, no arguments"]
    ut -->|"other file: URL"| refuse
    ut -->|"any other URI"| uuri[URI]
    desk[".desktop"] --> dt{"Type"}
    dt -->|Link| duri[URI from URL=]
    dt -->|Application| hand{"Exec is a launcher hand-off?"}
    hand -->|"xdg-open / gio open / steam / lutris / heroic /<br/>flatpak run of a launcher, with one URI"| duri
    hand -->|no| dexe["Executable: program from PATH,<br/>arguments as POSIX shell words, Path"]
    dt -->|other| refuse
```

| Format     | Target                                                                                                | Arguments                                                                 | Working directory |
|------------|-------------------------------------------------------------------------------------------------------|---------------------------------------------------------------------------|-------------------|
| `.lnk`     | The `EnvironmentVariableDataBlock` target if `HasExpString` is set and it is a valid path, else the `LinkInfo` local base path plus suffix (Unicode variants first) | The stored string: it is already a Windows command line                   | `WORKING_DIR`     |
| `.url`     | `URL=`: a `file:` URL to a local `.exe` is an executable; any other URI stays a URI                     | none                                                                      | none              |
| `.desktop` | `Exec`, with the spec's quoting and escapes, field codes removed; a bare program name is looked up in `PATH`. `Type=Link` gives its `URL` | The other words of `Exec`, quoted as POSIX shell words                    | `Path`            |

- **Arguments** are stored as the user would type them, so that the launcher's own splitting (Windows rules on
  Windows, POSIX shell words on Linux) gives the same argument vector as the shortcut.
- **`%VAR%` in `.lnk`** strings is expanded in one pass, for folder variables only: `SystemDrive`, `SystemRoot`,
  `windir`, `ProgramFiles`, `ProgramFiles(x86)`, `ProgramW6432`, `CommonProgramFiles`, `CommonProgramFiles(x86)`,
  `CommonProgramW6432`, `ProgramData`, `ALLUSERSPROFILE`, `PUBLIC`, `USERPROFILE`, `HOMEDRIVE`, `HOMEPATH`, `APPDATA`,
  `LOCALAPPDATA`. Any other name stays as written, as Windows keeps an unknown name. A value is never expanded again,
  so a variable that contains itself cannot loop.
- **Launcher hand-offs** in `.desktop` files become URIs: `xdg-open <uri>` (and `kde-open`, `gnome-open`,
  `exo-open`), `gio open <uri>`, `steam`, `lutris` or `heroic` with one URI, and `flatpak run` of the Steam, Lutris
  or Heroic Flatpak with one URI. An `env NAME=value` prefix is dropped there, because the OS opens a URI with its
  registered handler (Lutris writes `env LUTRIS_SKIP_INIT=1 lutris lutris:rungameid/…`). In `.lnk` files,
  `explorer.exe` or a launcher with one URI argument becomes that URI.
- **Every value is checked** with the checks of a typed launch config ([ADR 0014]): absolute paths, no UNC or device
  path, no control, bidi or zero-width characters, `.exe` on Windows, a valid URI with an allowed scheme. A value that
  fails refuses the whole shortcut with `validation.invalid`, and `details.field` names it (`target`,
  `launch_arguments`, `working_directory`, `icon`, `name`, or `shortcut` for a damaged file). No message repeats a
  value from the file.
- **Platform rules follow the format.** `.lnk` targets and `file:` URLs are Windows paths and get the Windows rules;
  `.desktop` paths get the Linux rules. The add-game flow offers `.lnk` and `.url` on Windows, and `.desktop` and
  `.url` on Linux. A `.url` that resolves to an `.exe` on Linux is refused there.

### Default matchers

- A shortcut whose target is the game's own executable (an executable with no wrapper) behaves exactly like picking
  that exe: `exe_name` and `exe_folder` matchers, or `exe_path` in a shared folder, per [ADR 0015] and [ADR 0016].
- A **wrapper** or a **URI** gets **no** default matchers. Its program (`steam`, `env`, `explorer.exe`) says nothing
  about the game, and its folder (`/usr/bin`, the Steam folder) holds other programs. The game page explains why
  there are no matchers and asks the user to add one, for example by picking the game's exe
  (`NoFolderReason::Wrapper`, `NoFolderReason::UriLaunch`; computed from the default launch config, so no column
  stores it).
- The duplicate-target check of a picked exe (`game.conflict`) applies to the game's own executable only. Many games
  start through one wrapper (`env`, `steam.exe`), so a wrapper target is no duplicate.

### Creation and confirmation

`games_add_via_picker` takes the shortcut from the same native picker as an exe ([ADR 0014]), and the core tells the
format by the extension. In one transaction it creates the game (named after the `.desktop` `Name`, else the
shortcut's file name without its extension), one default launch config from the target (the program's folder is the
working directory if the shortcut names none), and the default matchers above. An executable target must exist and
be launchable, as a picked exe must.

The user picks the shortcut but never sees what it runs. So the config starts **confirmed** (`Confirmed::ByNativePick`,
[ADR 0018]) only when it is exactly what picking the program would give: the game's own program (no wrapper), no
arguments, and a working directory that is empty or the program's folder. This is the rule of **Locate…**, and the
core uses one function for both. A target that is "the game's own program" is not enough: the wrapper list decides
only the default matchers, and a program it does not name can still run what its arguments say (`python3 -c '…'`,
`nohup sh -c …`, `msiexec /i http://…`). Every other config from a shortcut starts **unconfirmed**:

- The game's own program **with arguments or another working directory**: the first Play shows the native
  confirmation with the full target, arguments and working directory. The game keeps its default matchers.
- A **wrapper** executable (`env`, `cmd.exe`, `wine`, a game launcher, a shell, …): the first Play shows the native
  confirmation with the full target, arguments and working directory.
- A **URI**: anything but a game launcher's strict game start ([ADR 0018]) needs the native confirmation with the
  full URI on the first Play. A strict game start (`steam://rungameid/570`) opens without one, as always; it is
  stored unconfirmed too, so that one rule covers every URI.

After an approval the launcher stores the confirmation hash, as for any config. The launcher refuses a scheme on its
refused list at launch, confirmed or not.

On Windows the native dialog resolves a `.lnk` itself (the dialog plugin does not set `FOS_NODEREFERENCELINKS`): the
pick then returns the link's target, which is added as a picked exe, without the link's arguments. The `.lnk` parser
handles a `.lnk` path when one does come back.

### Icons

The result carries an optional icon hint for the asset pipeline (desktop.md § Assets):

- `.lnk`: the icon location (or the `IconEnvironmentDataBlock` with `HasExpIcon`) and the icon index; without one,
  the target exe itself, index 0. A wrapper's own icon is no hint.
- `.url`: `IconFile` and `IconIndex`. A web URL in `IconFile` is never fetched and gives no hint.
- `.desktop`: an absolute `Icon` path is a file; a name without `/` is an icon theme name.

The icon is only read, never run, so a location that is merely unusable (relative, an unexpanded `%VAR%`) gives no
hint. A location with hidden characters, or a UNC path, refuses the shortcut: reading it would connect to the host.

### Size caps

The add-game flow reads at most **1 MiB** of a `.lnk` file and **64 KiB** of a `.url` or `.desktop` file. A larger
file is refused from its size, without being read; a file that grows while it is read is refused after one byte more
than the cap. On Linux the file is opened without blocking and must be a regular file, so a FIFO cannot hang the
reader. The parsers refuse a larger input too, whoever calls them.

## Consequences

- Users can add games from the shortcuts their stores and launchers write, as v2 could from `.lnk` files.
- A game added from a Steam, Heroic or Lutris shortcut starts through the launcher, but is not tracked until the user
  adds a matcher. This is the price of not counting the launcher as the game. The game page says so.
- Strict parsing refuses some files that other readers accept: `.url` files in a legacy code page, a `.lnk` whose only
  target is a non-ASCII ANSI path, `Exec` lines with shell syntax (`sh -c '…'`, `$VAR`), duplicate keys or groups.
  The user can still pick the program itself.
- A `.lnk` to a shell item without a file path (a Store app) or to a network share is refused.
- `Terminal=true` in a `.desktop` file is ignored: the launcher starts no terminal.
- What a shortcut runs is shown before it first runs, unless it is just the game's own program: arguments, another
  working directory, a wrapper, or a URI that is not a strict game start asks once, in the native dialog. A shortcut
  to just the game's own exe starts at once, as the exe picked directly does.
- The icon hint goes to the asset pipeline from one call site in `Games::create_from_picked`.

[ADR 0014]: 0014-file-paths-from-native-pickers.md
[ADR 0015]: 0015-default-matchers-name-and-folder.md
[ADR 0016]: 0016-most-specific-matcher-wins.md
[ADR 0018]: 0018-launch-confirmations.md
