import type { MatcherKind, NoFolderReason } from '../models'

/** The four kinds of process matcher (desktop.md § Matchers), with the text that explains each one. */
export const MATCHER_KINDS: Record<
  MatcherKind,
  { label: string; help: string; example: string; exampleWindows: string }
> = {
  exe_name: {
    label: 'Program name',
    help: "The program's file name equals the value.",
    example: 'Game.exe',
    exampleWindows: 'Game.exe',
  },
  exe_path: {
    label: 'Program path',
    help: "The program's full path equals the value. Use it when other programs share the file name.",
    example: '/home/me/Games/Game/Game.exe',
    exampleWindows: 'C:\\Games\\Game\\Game.exe',
  },
  exe_folder: {
    label: 'Program folder',
    help: 'The program is in this folder or in a folder below it. This also finds a game that a small starter program opens.',
    example: '/home/me/Games/Game',
    exampleWindows: 'C:\\Games\\Game',
  },
  cmdline_contains: {
    label: 'Command line contains',
    help: 'The text appears in the command the program was started with. For Java and similar programs. On Linux, the programs that Steam, Heroic and Lutris use to start a game also contain its name.',
    example: 'Game.exe',
    exampleWindows: 'Game.exe',
  },
}

export const matcherKindLabel = (kind: MatcherKind): string => MATCHER_KINDS[kind].label

/**
 * Why a game has no "Program folder" matcher, or no matcher at all, in one or two sentences for the
 * game page (ADR 0015, ADR 0016, ADR 0019).
 */
export const NO_FOLDER_MESSAGES: Record<NoFolderReason, string> = {
  root: "This game has no Program folder matcher: its program is at the top of a drive or of a Wine prefix's C: drive, where every program would match.",
  home: 'This game has no Program folder matcher: its program is directly in your home folder, where many programs would match.',
  system:
    'This game has no Program folder matcher: its program is in a system folder, where many programs would match.',
  program_files:
    'This game has no Program folder matcher: its program is directly in a Program Files folder, where many programs would match.',
  shared_folder:
    'Another game uses the same folder, so this game matches on its program path instead. A path match wins over a folder match.',
  wrapper:
    "This game starts through another program, such as Steam, Wine or env, so GTT added no process matcher: that program's name and folder would also match other games. Add a matcher for the game's own program, for example its Program name.",
  uri_launch:
    "This game starts through a link that a launcher opens, so GTT added no process matcher. Add a matcher for the game's own program, for example its Program name.",
}
