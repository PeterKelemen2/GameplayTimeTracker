import type {
  BackupConfig,
  GameDetail,
  GameSummary,
  LaunchConfig,
  Matcher,
  Session,
  Snapshot,
} from '../models'

export const game = (overrides: Partial<GameSummary> = {}): GameSummary => ({
  id: 'g1',
  name: 'Hades',
  total_seconds: 0,
  last_played_at: null,
  created_at: 1_700_000_000_000,
  sgdb_id: null,
  icon_file: null,
  hero_file: null,
  ...overrides,
})

export const matcher = (overrides: Partial<Matcher> = {}): Matcher => ({
  id: 'm1',
  game_id: 'g1',
  kind: 'exe_name',
  value: 'Hades.exe',
  ...overrides,
})

export const launchConfig = (overrides: Partial<LaunchConfig> = {}): LaunchConfig => ({
  id: 'c1',
  game_id: 'g1',
  name: 'Default',
  kind: 'executable',
  target: '/games/Hades/Hades.exe',
  launch_arguments: null,
  working_directory: '/games/Hades',
  is_default: true,
  ...overrides,
})

export const detail = (overrides: Partial<GameDetail> = {}): GameDetail => ({
  ...game(),
  launch_configs: [launchConfig()],
  matchers: [matcher()],
  no_folder_reason: null,
  ...overrides,
})

export const runningSession = (overrides: Partial<Session> = {}): Session => ({
  id: 's1',
  game_id: 'g1',
  started_at: Date.now(),
  ended_at: null,
  last_activity_at: null,
  source: 'tracked',
  visibility: 'public',
  ...overrides,
})

/** An ended session. The defaults are one hour on 2026-12-14, in UTC. */
export const endedSession = (overrides: Partial<Session> = {}): Session => ({
  id: 's2',
  game_id: 'g1',
  started_at: Date.UTC(2026, 11, 14, 20, 0),
  ended_at: Date.UTC(2026, 11, 14, 21, 0),
  last_activity_at: Date.UTC(2026, 11, 14, 21, 0),
  source: 'tracked',
  visibility: 'public',
  ...overrides,
})

/** A save backup config with the defaults of the core: auto off, 60 minutes, auto snapshots kept 30 days. */
export const backupConfig = (overrides: Partial<BackupConfig> = {}): BackupConfig => ({
  game_id: 'g1',
  save_path: '/saves/Hades',
  include_globs: null,
  exclude_globs: null,
  auto_enabled: false,
  min_session_minutes: 60,
  auto_keep_last: null,
  auto_keep_days: 30,
  auto_keep_rule: 'or',
  manual_keep_last: null,
  manual_keep_days: null,
  manual_keep_rule: 'or',
  created_at: 1_700_000_000_000,
  updated_at: null,
  ...overrides,
})

/** A manual snapshot of 12 files and 3 MB on 2026-12-14, 20:00 UTC. */
export const snapshot = (overrides: Partial<Snapshot> = {}): Snapshot => ({
  id: 'sn1',
  game_id: 'g1',
  trigger: 'manual',
  created_at: Date.UTC(2026, 11, 14, 20, 0),
  note: null,
  file_count: 12,
  total_size: 3 * 1024 * 1024,
  skipped_count: 0,
  session_id: null,
  ...overrides,
})
