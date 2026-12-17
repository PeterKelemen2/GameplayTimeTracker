// The plain words for what an import reports. The core sends codes, never text that the user must read, so every
// sentence here is the UI's own. Text that comes from a file (game and theme names) is never part of these words: the
// templates show it as interpolated text only.
import type {
  ConfigDropReason,
  ImportKind,
  LegacySkipReason,
  NoSessionReason,
  PathIssue,
  SettingSkipReason,
  SettingsStatus,
  SgdbKeyOutcome,
  ShortcutOutcome,
  SkipReason,
  ThemeIssueCode,
  ThemeSkipReason,
} from '../bindings'

/** `1 game`, `2 games`. */
export const count = (n: number, one: string, many = `${one}s`): string =>
  `${n} ${n === 1 ? one : many}`

const KINDS: Record<ImportKind, readonly [one: string, many: string]> = {
  game: ['game', 'games'],
  launch_config: ['launch config', 'launch configs'],
  matcher: ['process matcher', 'process matchers'],
  session: ['session', 'sessions'],
  theme: ['theme', 'themes'],
  backup_config: ['save backup setting', 'save backup settings'],
}

/** `3 sessions` for a kind of entry that an import counts. */
export function countOf(n: number, kind: ImportKind): string {
  const [one, many] = KINDS[kind]
  return count(n, one, many)
}

/** Why entries of an export file were not imported. Each fits after "3 sessions skipped:". */
export const SKIP_REASONS: Record<SkipReason, string> = {
  legacy_key_taken: 'the same Gameplay Time Tracker 2 game is in your library already',
  sgdb_id_taken: 'another game in your library has the same SteamGridDB game',
  game_skipped: 'the game was skipped',
  other_game: 'the ID belongs to another game',
  duplicate_matcher: 'the game has a process matcher with this kind and value already',
  already_present: 'already in your data',
  overlap: 'an overlap with a session of the same game',
  starts_before_2000: 'too old: before the year 2000',
  ends_before_start: 'the end is before the start',
  longer_than_7_days: 'longer than 7 days',
  ends_in_future: 'the end is in the future',
  builtin_theme: 'the ID belongs to a built-in theme',
  not_reviewed:
    'it was not in the review that you approved, because your data changed while the review was open',
}

/** Why a save backup setting of an import was left out. Each fits after "left out because". */
export const CONFIG_DROP_REASONS: Record<ConfigDropReason, string> = {
  invalid_path:
    'its save folder is not a plain absolute path on a local drive (or it holds characters that GTT cannot use)',
  root: 'its save folder is the root of a drive',
  home: 'its save folder is your home folder, or a folder that holds it',
  user_folder: 'its save folder is a folder such as Documents, which holds much more than one game',
  system_folder: 'its save folder is a system folder',
  shared_folder: 'its save folder is a folder that many programs share',
  wine_prefix:
    'its save folder is a user folder of a Wine prefix, which holds much more than one game',
  gtt_data: 'its save folder is the data or backups folder of GTT itself',
  windows_path: 'its save folder is a Windows path, which cannot be used on this system',
  invalid_value: 'one of its values in v2 is not valid',
  not_reviewed:
    'it was not in the review that you approved, because your data changed while the review was open',
}

/** What an imported theme repair means. The built-in value replaced the one in the file. */
export const THEME_REPAIRS: Record<ThemeIssueCode, string> = {
  missing: 'was missing',
  invalid: 'was not valid',
  unknown_key: 'is not a theme setting that GTT knows, and was dropped',
}

/** Why an entry of v2's `data.json` was not imported. */
export const LEGACY_SKIP_REASONS: Record<LegacySkipReason, string> = {
  invalid_name: 'its name is empty or holds characters that GTT cannot use',
  too_much_playtime: 'it has more than 100 000 hours of playtime',
  already_imported: 'it was imported before (or the game was deleted since)',
  same_program: 'a game in your library already starts the same program',
  duplicate_in_file: 'an earlier entry is the same game, or starts the same program',
}

/** Why an imported game has no last session. All of its playtime is imported time then. */
export const NO_SESSION_REASONS: Record<NoSessionReason, string> = {
  no_last_play: 'v2 had no last session for it',
  no_date: 'v2 did not record when it was last played',
  bad_date: 'the date of its last session is not one that GTT can read',
  longer_than_total:
    'its last session is longer than its total playtime, so the data does not add up',
  too_long: 'its last session would be longer than 7 days',
  too_early: 'its last session would start before the year 2000',
  in_future: 'its last session would end in the future',
  exists: 'a session with the same ID exists already',
}

/** Why an imported game has no launch config (Windows). */
export const PATH_ISSUES: Record<PathIssue, string> = {
  empty: 'v2 had no program path for it',
  invalid: 'its program path cannot be used (it is not a plain path to an .exe file on a drive)',
  invalid_arguments: 'its launch arguments cannot be used, so GTT left the launch config out',
  not_reviewed:
    'its program was not in the review that you approved, because your library changed while the review was open',
}

/** Why a v2 setting was not imported. */
export const SETTING_SKIP_REASONS: Record<SettingSkipReason, string> = {
  invalid_value: 'the value is not valid',
  picked_folder: 'it is a choice about one PC, and the files came from a folder that you picked',
}

/** What happened to `settings.json`, when it was not read. Settings and themes are not imported then. */
export const SETTINGS_PROBLEMS: Record<Exclude<SettingsStatus, 'imported'>, string> = {
  missing: 'The folder has no settings.json, so GTT imported no settings and no themes.',
  unsupported:
    'settings.json is not in the format of Gameplay Time Tracker 2.0.0, so GTT imported no settings and no themes.',
  damaged: 'settings.json is damaged, so GTT imported no settings and no themes.',
  too_large: 'settings.json is too large, so GTT imported no settings and no themes.',
  unreadable: 'GTT could not read settings.json, so it imported no settings and no themes.',
}

/** Why a v2 theme was not imported. */
export const THEME_SKIP_REASONS: Record<ThemeSkipReason, string> = {
  invalid_name: 'its name is missing or cannot be used',
  no_colors: 'it has no colors',
  name_taken: 'a theme with this name exists already',
  too_many: 'GTT has the most themes that it can hold',
}

/** What happened to the SteamGridDB key of v2. `none` says nothing. */
export const SGDB_KEY_OUTCOMES: Record<Exclude<SgdbKeyOutcome, 'none'>, string> = {
  imported: 'Your SteamGridDB key was imported.',
  key_exists:
    'You have saved a SteamGridDB key in GTT already, so GTT kept it and did not import the key of v2.',
  refused: 'The SteamGridDB key of v2 is not a valid key, so GTT did not import it.',
  failed: 'GTT could not save the SteamGridDB key of v2 in the system credential store.',
}

/** What happened to v2's Startup shortcut. `none` says nothing. */
export const SHORTCUT_OUTCOMES: Record<Exclude<ShortcutOutcome, 'none'>, string> = {
  deleted: 'You deleted the shortcut that starts Gameplay Time Tracker 2 at login.',
  kept: 'You kept the shortcut that starts Gameplay Time Tracker 2 at login. The old app will still start with Windows until you remove it.',
  failed:
    'GTT could not delete the shortcut that starts Gameplay Time Tracker 2 at login. Remove it by hand from your Startup folder.',
}
