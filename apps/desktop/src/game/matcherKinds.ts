import type { MatcherKind } from '../models'

/** The three kinds of process matcher (desktop.md § Tracking), with the text that explains each one. */
export const MATCHER_KINDS: Record<
  MatcherKind,
  { label: string; help: string; example: string; exampleWindows: string }
> = {
  exe_name: {
    label: 'Program name',
    help: "The program's file name equals the value. The usual choice.",
    example: 'Game.exe',
    exampleWindows: 'Game.exe',
  },
  exe_path: {
    label: 'Program path',
    help: "The program's full path equals the value. Use it when other programs share the file name.",
    example: '/home/me/Games/Game/Game.exe',
    exampleWindows: 'C:\\Games\\Game\\Game.exe',
  },
  cmdline_contains: {
    label: 'Command line contains',
    help: 'The text appears in the command the program was started with. For launchers, Java, and Wine or Proton games.',
    example: 'Game.exe',
    exampleWindows: 'Game.exe',
  },
}

export const matcherKindLabel = (kind: MatcherKind): string => MATCHER_KINDS[kind].label
