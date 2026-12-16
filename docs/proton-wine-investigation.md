# Proton and Wine investigation

This is the gate before M2 in the [roadmap](roadmap.md#m1-tracking-core). It records how Wine and Proton games look
to the tracker on Linux. The default matcher for games added from a Wine prefix is decided from these results, in an
ADR.

**Status:** done. All eight cases are done, and the [GTT tracker tests](#gtt-tracker-tests) confirm the main findings. The decision is [ADR 0015](decisions/0015-default-matchers-name-and-folder.md).

## Method

[scripts/wine-process-probe.sh](../scripts/wine-process-probe.sh) prints `exe`, `comm`, `argv` and the parent of every
Wine, Proton, umu, Lutris and Heroic process. Each run is also saved to `scripts/probe-output/` (not committed).

Paths in this document use placeholders: `<steam-library>` is a Steam library folder, `<prefix>` is the Wine prefix
of the game in that case, `<data-drive>` is the mount point of a data drive, and `<games>` is a folder of installed games on it. `~` is the home folder. The default
folders of Steam and Heroic under `~` are shown as they are.

For each case:

1. Start the game and wait until it runs.
2. Run the probe.
3. Quit the game, then run the probe again after 1 s and after about 10 s.

## Test cases

| # | Case                                         | Status   | Title used                                   |
|---|----------------------------------------------|----------|----------------------------------------------|
| 1 | Plain Wine                                   | Done     | `wine notepad`, Wine 11.23, default prefix  |
| 2 | Steam with Proton                            | Done     | Jacksmith: Weapons and Warriors, GE-Proton 10-34 |
| 3 | Stub exe that starts the real game           | Done     | AC Revelations (game in the same folder), Cyberpunk 2077 (game in a subfolder) |
| 4 | Publisher launcher in the prefix             | Done     | AC Revelations, Ubisoft Connect, Heroic with system Wine 11 |
| 5 | 32-bit game                                  | Done     | Jacksmith (Adobe AIR, 32-bit)                |
| 6 | Heroic (umu, GE-Proton)                      | Done     | Need for Speed Underground 2, GE-Proton 10-34 |
| 7 | Lutris (Wine runner)                         | Done     | Need for Speed Underground 2 (a copy of the case 6 prefix), Wine-GE 8-26 and system Wine 11.23 |
| 8 | Install path with spaces                     | Done     | Jacksmith                                    |

## Results

### Case 1: plain Wine (`wine notepad`)

| Field     | Value                                      |
|-----------|--------------------------------------------|
| `exe`     | `/usr/lib/wine/x86_64-unix/wine-preloader` |
| `comm`    | `notepad.exe`                              |
| `argv[0]` | `C:\windows\system32\notepad.exe`          |
| Parent    | `systemd`                                  |

- Wine 11 uses `wine-preloader` in `x86_64-unix/`, not `wine64-preloader`.
- A program inside the prefix has a `C:\` path in `argv[0]`, not a `Z:\` path.
- All Wine processes have `systemd` as their parent.
- `start.exe /exec` runs next to the program and stops with it.
- After exit: `notepad.exe` and `start.exe` were gone after 1 s. The Wine services (`services.exe`, `rpcss.exe` and
  others) were gone after 7 s.

### Cases 2, 5 and 8: Steam with Proton (Jacksmith)

Steam app 3580580. A 32-bit Adobe AIR game with `Jacksmith.exe` in
`<steam-library>/steamapps/common/Jacksmith Weapons and Warriors/`.

| Field     | Value                                                                                  |
|-----------|----------------------------------------------------------------------------------------|
| `exe`     | `~/.local/share/Steam/compatibilitytools.d/GE-Proton10-34/files/bin/wine-preloader`    |
| `comm`    | `Jacksmith.exe`                                                                        |
| `argv[0]` | `Z:\<steam-library>\steamapps\common\Jacksmith Weapons and Warriors\Jacksmith.exe` |
| Parent    | `pv-adverb`                                                                            |

The process chain:

```mermaid
flowchart TD
    steam[steam] --> launch[steam-runtime-launch-client]
    sup[steam-runtime-supervisor] --> reaper
    reaper --> bwrap[srt-bwrap]
    bwrap --> adverb[pv-adverb]
    adverb --> proton["python3 proton waitforexitandrun"]
    proton --> wrapper["steam.exe (Proton wrapper)"]
    adverb --> services["Wine services: wineserver, services.exe, explorer.exe, ..."]
    adverb --> game["Jacksmith.exe (the game)"]
```

- The game started about 4 s after the launch.
- The game uses the 32-bit `wine-preloader`. The Wine services use `wine64-preloader`.
- The path with spaces is intact in `argv[0]`.
- Seven Linux-side processes have the full Linux path of `Jacksmith.exe` in their command line:
  `steam-runtime-launch-client`, `steam-runtime-supervisor`, `reaper`, `srt-bwrap`, `pv-adverb`, the `proton` script
  and Proton's `steam.exe` wrapper.
- Proton's wrapper has the `argv[0]` `c:\windows\system32\steam.exe`, in lower case.
- `xalia.exe` has the `argv[0]` `\\?\Z:\...\files\share\wine/../xalia/xalia.exe`, with a `\\?\` prefix and both
  slash kinds.
- The game is a child of `pv-adverb`, not of Proton's `steam.exe` wrapper.
- After exit: no matching process was left after 1 s. `waitforexitandrun` stopped the full chain with the game.
- The game ran for about 1 min 25 s, and the user quit it.

### Case 6: Heroic (Need for Speed Underground 2)

A sideloaded Heroic game, run with GE-Proton 10-34 through umu. The game is installed inside its own prefix:
`<prefix>/drive_c/Program Files (x86)/EA GAMES/Need for Speed Underground 2/SPEED2.EXE`.

| Field         | Value                                                                                   |
|---------------|-----------------------------------------------------------------------------------------|
| `exe`         | `~/.config/heroic/tools/proton/GE-Proton10-34/files/bin/wine-preloader`                 |
| `comm`        | `SPEED2.EXE`                                                                            |
| `argv[0]`     | `C:\Program Files (x86)\EA GAMES\Need for Speed Underground 2\SPEED2.EXE`               |
| Parent        | `pv-adverb`                                                                             |
| `cwd`         | `<prefix>/drive_c/Program Files (x86)/EA GAMES/Need for Speed Underground 2` |
| `WINEPREFIX`  | `<prefix>/pfx/` (umu makes `pfx` a link to `.`)                |

The process chain:

```mermaid
flowchart TD
    heroic["Heroic (electron)"] --> umu["python3 umu_run.py"]
    umu --> bwrap[srt-bwrap]
    bwrap --> adverb[pv-adverb]
    adverb --> proton["python3 proton waitforexitandrun"]
    proton --> wrapper["umu.exe (Proton wrapper)"]
    adverb --> services["Wine services: wineserver, services.exe, explorer.exe, ..."]
    adverb --> game["SPEED2.EXE (the game)"]
```

- The game started about 6 s after the launch.
- The chain is the same as Steam's container chain, with `umu.exe` in place of `steam.exe`. Five Linux-side processes
  have the full Linux path of `SPEED2.EXE` in their command line.
- The game uses the 32-bit `wine-preloader`.
- `argv[0]` is a `C:\` path, because the game is in `drive_c`. A `Z:\` → `/` conversion does not give the Linux path.
- The prefix has many drive letters in `dosdevices/`: `c:` → `../drive_c`, `s:` → `<data-drive>`, `x:` → the home
  folder, `z:` → `/` and others. `xalia.exe` has an `X:\` path in `argv[0]`.
- The `s:` link was made at the time of this launch. Drive letters can change between launches.
- Heroic has three games with the exe name `SPEED2.EXE`: this one, "Need For Speed Underground 2 Mod" and
  "Need For Speed Underground 2 Mod Test". They are in different folders and two different prefixes.
- After exit: after 1 s, only the Heroic window processes (`electron`) were left. `waitforexitandrun` stopped the full
  chain with the game.

### Cases 3 and 4: Heroic with Ubisoft Connect (AC Revelations)

A sideloaded Heroic game, run with system Wine 11 (`/usr/bin/wine`), not Proton. The prefix
`<prefix>` has Ubisoft Connect installed. Heroic starts
`...\Ubisoft Game Launcher\games\Assassin's Creed Revelations\AssassinsCreedRevelations.exe`.

Timeline (from the probe and from the Ubisoft Connect log `logs/launcher_log.txt` in the prefix):

| Time     | Event                                                                                      |
|----------|--------------------------------------------------------------------------------------------|
| 18:24:12 | Heroic boots the prefix. `wineboot` runs two times. The PunkBuster service `PnkBstrA.exe` starts. |
| 18:24:17 | `AssassinsCreedRevelations.exe` starts (the exe that Heroic points at).                    |
| 18:24:18 | It starts `UbisoftGameLauncher.exe` and `upc.exe` (Ubisoft Connect).                       |
| 18:24:19 | `AssassinsCreedRevelations.exe` stops, after 2 s.                                          |
| 18:24:33 | Ubisoft Connect starts the real game, `ACRSP.exe`. The user did not click Play.            |
| 18:27:35 | The user quits the game. `ACRSP.exe` stops.                                                |
| 18:27:36 | `UbisoftGameLauncher.exe` stops.                                                           |
| 18:30:10 | The user closes Ubisoft Connect. `upc.exe` and its `UplayWebCore.exe` processes stop.      |
| 18:30:19 | No Windows process is left in the prefix.                                                  |

The real game process:

| Field     | Value                                                                                               |
|-----------|-----------------------------------------------------------------------------------------------------|
| `exe`     | `/usr/lib/wine/x86_64-unix/wine-preloader`                                                          |
| `comm`    | `ACRSP.exe`                                                                                         |
| `argv[0]` | `C:/Program Files (x86)/Ubisoft/Ubisoft Game Launcher/games/Assassin's Creed Revelations/ACRSP.exe` |
| Parent    | `systemd`                                                                                           |

- The exe that Heroic points at is a stub. It runs for 2 s. The real game is `ACRSP.exe` in the same folder.
- `argv[0]` of the real game uses forward slashes (`C:/...`). All other processes so far used backslashes.
- `UbisoftGameLauncher.exe` gets the game path as base64 in `-upc_exe_path`. Its command line does not contain
  `ACRSP.exe` as plain text.
- `UbisoftGameLauncher.exe` stopped 1 s after the game. `upc.exe` stayed open until the user closed it, 2.5 min later.
- Ubisoft Connect is a Chromium app. Its processes have `comm` values such as `CrRendererMain`, `CrGpuMain`,
  `network.CrUtili` and `unzip.CrUtility`. Their `argv[0]` is still `...\UplayWebCore.exe`.
- With system Wine, all processes have `systemd` as their parent, as in case 1.

### Case 3: Heroic with a stub and a game in a subfolder (Cyberpunk 2077)

A GOG game in Heroic, run with GE-Proton 11-7 through umu. The game is installed outside its prefix, in
`<data-drive>/<games>/Cyberpunk 2077/`. The GOG data names `REDprelauncher.exe` in that folder as the main exe. The
real game is `bin\x64\Cyberpunk2077.exe`. For this test, Heroic's "target exe" setting was cleared, so Heroic started
`REDprelauncher.exe`. The setting was restored after the test.

| Time     | Event                                                                                            |
|----------|--------------------------------------------------------------------------------------------------|
| 18:39:13 | Heroic starts the prefix. The first process has a Linux `argv[0]` (`.../x86_64-unix/wine`).     |
| 18:39:14 | `REDprelauncher.exe` starts. It runs `msiexec.exe` to install or update REDlauncher.             |
| 18:39:21 | `REDlauncher.exe` starts. `REDprelauncher.exe` stops, after 7 s.                                 |
| 18:39:25 | REDlauncher opens its window (Qt WebEngine) and runs `REDupdater.exe` two times.                 |
| 18:40:05 | The user clicks Play. `Cyberpunk2077.exe` and `REDEngineErrorReporter.exe` start.                |
| 18:40:09 | REDlauncher stops by itself.                                                                     |
| 18:42:30 | The user quits the game. `REDEngineErrorReporter.exe` stops.                                     |
| 18:42:31 | `Cyberpunk2077.exe` and Proton's `umu.exe` wrapper stop.                                         |
| 18:42:36 | No Windows process is left in the prefix.                                                        |

| Process                      | `exe`                                     | `comm`            | `argv[0]`                                                   |
|------------------------------|-------------------------------------------|-------------------|-------------------------------------------------------------|
| The game                     | `.../lib/wine/i386-unix/wine64-preloader` | `GameThread`      | `S:\<games>\Cyberpunk 2077\bin\x64\Cyberpunk2077.exe`       |
| The stub                     | (not recorded)                            | `REDprelauncher.` | `S:\<games>\Cyberpunk 2077\REDprelauncher.exe`              |
| The launcher                 | (not recorded)                            | `REDlauncher.exe` | `C:\users\steamuser\AppData\Local\Programs\CD Projekt Red\REDlauncher\REDlauncher.exe` |
| The crash reporter           | `.../lib/wine/i386-unix/wine64-preloader` | `REDEngineErrorR` | `REDEngineErrorReporter.exe`, with no folder                |
| Proton's wrapper             | `.../lib/wine/x86_64-unix/wine-preloader` | `umu.exe`         | `c:\windows\system32\umu.exe`                               |

- The stub is in the game folder. The game is in `bin\x64\`, below it. The launcher is in the prefix's user folder,
  outside the game folder.
- The game folder is on drive `S:`, which Proton maps to the data drive. A game outside the prefix does not always have
  a `Z:\` path.
- The game sets `comm` to the name of its main thread, `GameThread`. `comm` has no relation to the exe name here.
- `argv[0]` of the crash reporter is only a file name, with no folder. Its Linux path cannot be found from `argv[0]`.
- The 64-bit game runs on a loader called `wine64-preloader` in an `i386-unix` folder.
- PID 85470 started with the Linux `argv[0]` `.../x86_64-unix/wine`. Later the same PID had the `argv[0]`
  `c:\windows\system32\umu.exe`. `argv[0]` can change while the PID stays the same.
- REDlauncher stopped by itself 4 s after the game started. Ubisoft Connect (cases 3 and 4) stayed open.
- `umu.exe` had the Linux path of `REDprelauncher.exe` in its command line. It ran from 18:39:13 to 18:42:31, from
  the start of the stub to the end of the game.

### Case 7: Lutris (Need for Speed Underground 2)

Lutris 0.5.23 with its Wine runner. The game is a copy of the case 6 prefix, so that Lutris could not change the prefix
that Heroic uses. Lutris starts the game through `lutris-wrapper` and `gamemoderun`, with no umu and no container.
There were three runs:

| Run | Wine            | DXVK | Result                                                                                  |
|-----|-----------------|------|-----------------------------------------------------------------------------------------|
| 1   | Wine-GE 8-26    | On   | The game process started, but it showed no window and used no CPU. Stopped after 74 s.  |
| 2   | Wine-GE 8-26    | Off  | The game stopped with exit code 5 after about 2 s.                                      |
| 3   | System Wine 11.23 | Off | The prefix was copied again first. The game ran for 81 s and the user quit it.          |

Runs 1 and 2 failed because the GE-Proton 10 prefix does not work with the older Wine-GE 8. This is a problem of the
game setup, not of the tracker. The process data from them is still valid.

The game process in runs 1 and 3:

| Field     | Run 1 (Wine-GE 8-26)                                               | Run 3 (Wine 11.23)                                        |
|-----------|--------------------------------------------------------------------|-----------------------------------------------------------|
| `exe`     | `~/.local/share/lutris/runners/wine/wine-ge-8-26-x86_64/bin/wine-preloader` | `/usr/lib/wine/x86_64-unix/wine-preloader`       |
| `comm`    | `SPEED2.EXE`                                                       | `SPEED2.EXE`                                              |
| `argv[0]` | `<prefix>/drive_c/Program Files (x86)/EA GAMES/Need for Speed Underground 2/SPEED2.EXE`, a Linux path | `C:\Program Files (x86)\EA GAMES\Need for Speed Underground 2\SPEED2.EXE` |
| PID       | The same PID as the first `wine` process that Lutris started      | A new PID. The first process became `start.exe /exec`.    |
| Parent    | `lutris-wrapper`                                                   | `lutris-wrapper`                                          |

The process chain:

```mermaid
flowchart TD
    lutris["lutris (python3)"] --> wrapper["lutris-wrapper (python3), with the game title in its command line"]
    wrapper --> first["first wine process: the game in run 1, start.exe /exec in run 3"]
    wrapper --> services["Wine services: wineserver, services.exe, explorer.exe, ..."]
    wrapper --> game["SPEED2.EXE in run 3"]
```

- `lutris-wrapper` keeps all Wine processes as its children. Its command line has the game title and the Linux path of
  the exe.
- Both runs had `WINEPREFIX` and `LUTRIS_GAME_UUID` in the environment of the game.
- In run 1, PID 208428 started with the `argv[0]` `.../bin/wine` and then became `SPEED2.EXE`. In run 3, PID 281494
  started as `/usr/lib/wine/x86_64-unix/wine` and became `start.exe`, with no folder in `argv[0]`.
- Run 3 started after 14 s, because Wine 11 updated the copied prefix first (`wineboot`, `control.exe`, `msiexec`).
- In run 1 the game process stayed alive with no window. To the process list, it looked the same as a running game.
- Run 2 lasted about 2 s. [ADR 0013](decisions/0013-sessions-written-at-minimum-length.md) drops sessions shorter
  than `tracking.min_session_s` (10 s by default), so GTT records nothing for it.
- After exit in run 3: `start.exe` stopped with the game. The Wine services stopped 3 s to 4 s later, and the prefix was
  down after 9 s. On Stop in run 1 (`wineserver -k`), all processes stopped in the same second. Lutris saw both at once.

### GTT tracker tests

#### NFSU2 through Heroic

The same game as case 6, tracked by GTT itself with the `track_process` example of `desktop-core`
(`cargo run -p desktop-core --example track_process -- <exe> <database> 10`). The example adds the game from the exe
path, as the app does, which gives one `exe_name` matcher `SPEED2.EXE`. It uses the production process source, clocks,
matcher index, state machine and a real database. `tracking.min_session_s` was 10 s (the default), the poll interval
500 ms and the grace period 1 s. The watcher of the probe ran at the same time as a reference.

| Event            | Reference (1 s checks)        | GTT                                                         |
|------------------|-------------------------------|-------------------------------------------------------------|
| Game starts      | `SPEED2.EXE` seen at 18:54:34 | `started_at` 18:54:34.784                                   |
| Minimum reached  |                               | Row written and `session-started` sent at 18:54:45.28       |
| Game stops       | `SPEED2.EXE` gone at 18:55:50 | `ended_at` 18:55:49.283, `session-ended` sent at 18:55:50.78 |
| Length           | about 75 s                    | 74.5 s                                                      |

- GTT wrote exactly one `game_session` row, with `source` = `tracked` and `last_activity_at` = `ended_at`.
- `ended_at` is the last poll that saw the game, as the state machine specifies.
- The `list_processes` example showed the same values as the probe. The game has the `argv[0]` name `SPEED2.EXE`.
  Proton's wrapper has the `argv[0]` name `umu.exe`, so the `exe_name` matcher ignores it, although its command line
  has the full path of `SPEED2.EXE`.

#### AC Revelations through Heroic, matched on the stub and on the game

Two instances of `track_process` ran at the same time, each with its own database and the same settings as the NFSU2
test:

- A: the game added from `AssassinsCreedRevelations.exe`, the exe that Heroic starts and that a user would pick.
- B: the game added from `ACRSP.exe`, the real game.

| Event                                      | Reference (1 s checks)      | A (stub)   | B (`ACRSP.exe`)                     |
|--------------------------------------------|-----------------------------|------------|-------------------------------------|
| Stub runs                                  | 18:58:57 to 18:58:58        | No session | —                                   |
| A short `ACRSP.exe` (bare `argv[0]`) runs  | 18:58:57 to 18:58:58        | —          | No session (shorter than 10 s)      |
| Ubisoft Connect starts the real game       | 18:59:14                    | —          | `started_at` 18:59:14.636           |
| The user quits the game                    | `ACRSP.exe` gone at 19:00:30 | —         | `ended_at` 19:00:29.134             |
| Rows in `game_session`                     |                             | 0          | 1 (74.5 s)                          |

- This confirms finding 10 with GTT itself: a game added from the stub gets no playtime at all.
- In this run, the stub also started a short `ACRSP.exe` with only the file name as `argv[0]`. It stopped after about
  1 s. The run before did not show it.
- The PID of the real game first had the `argv[0]` `/usr/lib/wine/x86_64-unix/wine` and then
  `C:/.../ACRSP.exe`. GTT started the session within the same second. This confirms finding 13 with a real game.

### All `argv` values have empty arguments at the end

Wine writes over the original argument area. `/proc/<pid>/cmdline` then ends with about 100 empty arguments. This was
the same in plain Wine and in Proton.

## Findings

1. **`exe_name` on the file name of `argv[0]` works in all cases so far.** The tracker already does this
   ([index.rs](../crates/desktop-core/src/tracker/index.rs)), and it does not depend on the loader name.
2. **`exe_path` never matches a Wine or Proton game.** `exe` is always the Wine loader. The path that the user picks
   is in `argv[0]` as a Windows path. Proposal: also compare `exe_path` with `argv[0]` converted to a Linux path:
   - If `argv[0]` is already a Linux path (older Wine, case 7 run 1), compare it directly.
   - Remove a `\\?\` prefix.
   - Read `WINEPREFIX` from `/proc/<pid>/environ`. Under Proton without it, use `STEAM_COMPAT_DATA_PATH` + `/pfx`.
   - Resolve the drive letter through `$WINEPREFIX/dosdevices/<letter>:`. Do not assume `Z:` → `/`: a game in
     `drive_c` has a `C:\` path (case 6).
   - Accept both `\` and `/` after the drive letter (case 4 has `C:/...`). Replace backslashes with `/` and add the
     rest of the path.
   - Compare the converted part without case, because Wine ignores case and Linux does not.
   - Resolve the drive letters on each new process, not once when the game is added (finding 9).
   - `/proc/<pid>/cwd` also gives the game folder in cases 2 and 6, but a game can change it. Use it only as a hint.
   - `argv[0]` can be a file name with no folder (the crash reporter in case 3). Then there is no path to compare.
3. **`exe_name` alone cannot tell apart games with the same exe name.** Case 6 has three Heroic games named
   `SPEED2.EXE` (the original and two modded copies). With `exe_name` matchers, one game would count time for all three.
   Only `exe_path` can tell them apart, and on Linux that needs finding 2.
4. **`cmdline_contains` is too broad as a default for Proton games.** The Steam and Heroic launch processes match too
   (and `lutris-wrapper` in case 7).
   They start before the game, so the session would include the Proton start time (4 s to 6 s in cases 2 and 6). They stop with the last
   process in the prefix. When a stub and a launcher come first, the session includes the launcher time too (52 s in
   case 3, from the stub to the game).
5. **The process tree cannot link a launcher or stub to its game.** Plain Wine gives `systemd` as the parent (cases 1
   and 4). Proton (Steam and Heroic) gives `pv-adverb`, and the game is not a child of the wrapper. Lutris gives
   `lutris-wrapper` for all Wine processes (case 7). In all cases, a stub and its game are not parent and child.
6. **Do not identify Wine processes by the loader name or its folder.** It can be `wine-preloader` or `wine64-preloader`, in
   `/usr/lib/wine/x86_64-unix/` or in a Proton `files/bin/`. The tests use `wine64-preloader` only.
7. **`comm` is not reliable.** Wine sets it to the program name, but the kernel cuts it at 15 characters
   (`AssassinsCreedR`). Chromium-based launchers also rename their processes (`CrRendererMain`), and games can set it
   to a thread name (`GameThread` in case 3).
8. **The command line needs cleanup before it is shown in the UI.** Remove the empty arguments at the end.
9. **Drive letters are not fixed.** Proton made the `s:` → `<data-drive>` link at launch time (case 6).
10. **The exe that the user picks is not always the game.** In case 4, the picked exe stops after 2 s, and the game
    runs as `ACRSP.exe`. An `exe_name` or `exe_path` matcher on the picked exe sees only the 2 s of the stub. This is
    shorter than `tracking.min_session_s`, so GTT records nothing at all for the game ([ADR
    0013](decisions/0013-sessions-written-at-minimum-length.md)). Proposal: a
    folder matcher, which matches a process when its exe path (converted as in finding 2) is in the folder of the
    picked exe or below it. In case 4 it matches the stub and `ACRSP.exe`, and not Ubisoft Connect, which is in a
    parent folder. Case 3 confirms it for a game in a subfolder: the stub `REDprelauncher.exe` is in the game folder,
    the game is in `bin\x64\` below it, and REDlauncher is outside it. Unreal games have the same layout
    (`Binaries\Win64\`). The folder matcher does not match a process whose `argv[0]` has no folder, such as the crash
    reporter in case 3. This is not a problem when the game process itself matches.
11. **`argv[0]` can use forward slashes.** `file_name()` in
    [source.rs](../crates/desktop-core/src/tracker/source.rs) already splits on `/` and `\`. The path conversion
    of finding 2 must also accept both.
12. **Some launchers stay open after the game.** `upc.exe` ran 2.5 min after the game stopped (case 4). REDlauncher
    stopped when the game started (case 3). A matcher on a launcher process can make the session too long. The launch-chain processes of Proton (finding 4) do not have this
    problem, because they stop with the game.
13. **`argv[0]` can change while the PID stays the same.** In case 3, one PID first had a Linux `argv[0]` and later
    `c:\windows\system32\umu.exe`. The process cache must not keep the first `argv[0]` of a PID for its whole life.
    On Linux the cache reads a process again when its `exe` link or `comm` changes
    ([system.rs](../crates/desktop-core/src/tracker/system.rs), `exec_stamp`). In case 3 both changed, so the cache
    reads the new `argv[0]`. Add a test with this sequence. A game that renames its main thread (`GameThread`) also
    changes `comm`, which costs one more read and nothing else. Case 7 shows the same change under Lutris.
14. **A game that hangs looks the same as a game that runs.** In case 7 run 1, the game had no window and used no CPU
    for 74 s. GTT would record 74 s of play. The process list cannot show the difference.
15. **The form of `argv[0]` depends on the Wine version, not on the launcher.** The same Lutris entry gave a Linux path
    with Wine-GE 8 and a `C:\` path with Wine 11 (case 7). The tracker must accept both forms (finding 2).

## Still open

- Nothing. The decision is in [ADR 0015](decisions/0015-default-matchers-name-and-folder.md).
