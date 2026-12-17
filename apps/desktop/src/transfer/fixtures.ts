// Import results as the core returns them, for the tests of the import UI. Each builder gives a plain result that a
// test then changes.
import type {
  ImportedGame_Serialize as ImportedGame,
  ImportSummary_Serialize as ImportSummary,
  LegacyDetection_Serialize as LegacyDetection,
  LegacySummary_Serialize as LegacySummary,
} from '../bindings'

const none = { new: 0, changed: 0, unchanged: 0, skipped: 0 }

/** A merge that added one game with its launch config, matcher and two sessions. */
export function importSummary(overrides: Partial<ImportSummary> = {}): ImportSummary {
  return {
    mode: 'merge',
    games: { new: 1, changed: 0, unchanged: 0, skipped: 0 },
    launch_configs: { new: 1, changed: 0, unchanged: 0, skipped: 0 },
    matchers: { new: 1, changed: 0, unchanged: 0, skipped: 0 },
    sessions: { new: 2, changed: 0, unchanged: 0, skipped: 0 },
    themes: { ...none },
    backup_configs: { ...none },
    backup_configs_dropped: [],
    backup_configs_dropped_total: 0,
    kept_for_backups: [],
    unconfirmed_launch_configs: 1,
    settings_changed: [],
    settings_skipped: [],
    settings_skipped_total: 0,
    skipped: [],
    skipped_total: 0,
    theme_repairs: [],
    theme_repairs_total: 0,
    deleted: null,
    ...overrides,
  }
}

export function importedGame(overrides: Partial<ImportedGame> = {}): ImportedGame {
  return {
    id: 'g1',
    name: 'Hades',
    total_seconds: 12 * 3600 + 5 * 60,
    session: true,
    no_session: null,
    launch_config: true,
    path_issue: null,
    matcher: true,
    ...overrides,
  }
}

/** One imported game, and settings that were read with nothing to report. */
export function legacySummary(overrides: Partial<LegacySummary> = {}): LegacySummary {
  return {
    games: [importedGame()],
    skipped: [],
    launch_configs_supported: true,
    backup_configs_added: 0,
    backup_configs_already_set: 0,
    backup_configs_dropped: [],
    settings_status: 'imported',
    settings_imported: [],
    settings_skipped: [],
    themes_imported: [],
    themes_skipped: [],
    theme_colors_repaired: 0,
    pinned_theme: null,
    sgdb_key: 'none',
    remote_password_left_behind: false,
    ...overrides,
  }
}

/** What `legacy_detect` returns when the library shows the offer. */
export function detection(overrides: Partial<LegacyDetection> = {}): LegacyDetection {
  return {
    supported: true,
    games: 12,
    total_seconds: 345 * 3600 + 20 * 60,
    has_settings: true,
    imported_at: null,
    offer_dismissed_at: null,
    show_offer: true,
    ...overrides,
  }
}
