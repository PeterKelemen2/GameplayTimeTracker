# 0016: The most specific matcher wins; a game in a shared folder matches on its path

**Status:** Accepted (2026-12-16). Amends [ADR 0015](0015-default-matchers-name-and-folder.md).

## Context

ADR 0015 gives a new game an `exe_name` and an `exe_folder` matcher, and lets path and folder matches win over name
matches. It also gives a game no folder matcher when its folder contains, or is inside, another game's folder.

The implementation found a case that ADR 0015 gets wrong: two games in one folder, for example `Game.exe` and
`GameMultiplayer.exe` added as two games.

- Game A gets an `exe_folder` matcher for the folder.
- Game B gets no folder matcher, because its folder is A's. It has only `exe_name`.
- When B runs, A's folder matcher matches B's process. A folder match wins over a name match, so B's time goes to A,
  and B gets none. Before ADR 0015, B was tracked correctly.

## Decision

### Order of the matches

For each process, the tracker takes the first of these that matches at least one game, and only those games count
for the process:

1. `exe_path`
2. `exe_folder`, the deepest folder only: a folder below another folder wins over it
3. `exe_name` and `cmdline_contains`, as before

Two games with the same folder (or the same path) both count, as before.

### Default matchers

`create_from_path` adds, besides `exe_name`:

- `exe_folder` with the folder of the picked exe, as in ADR 0015
- if another game that is not deleted already has that folder as its `exe_folder`: an `exe_path` matcher with the
  path of the picked exe instead. The game page says why (`NoFolderReason::SharedFolder`).

A folder that contains, or is inside, another game's folder now gets its folder matcher. The deepest folder wins, so
each game keeps the processes of its own folder.

The other rules of ADR 0015 stay: no folder matcher for a folder that is too broad, the Wine paths from `argv[0]`, and
the letter case.

## Consequences

- Two games in one folder are tracked separately: B's process matches B's path, which wins over A's folder.
- A game in a subfolder of another game's folder (a mod in `Game/mods/X/`, tools in `Game/tools/`) gets its own
  folder matcher and its own time.
- When the user adds a path matcher by hand, it takes its processes from every folder matcher. This is the way to
  correct a folder matcher that takes too much.
- `MatcherIndex` keeps the deepest folder match per process; the cost is the same, one lookup per folder of a process
  path.
- [desktop.md § Matchers](../architecture/desktop.md#matchers) describes the result.
