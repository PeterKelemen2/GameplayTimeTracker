<script setup lang="ts">
// What the import of Gameplay Time Tracker 2 data did (legacy-import.md, ADR 0027): the games, what was skipped and
// why, the playtime that became imported time, the settings and themes, and what was left behind. The library banner
// and Settings → Data show it in the same way. Game and theme names come from v2's files: they are shown as text only,
// in interpolations, and the core sends a name only when it is a valid one.
import { computed } from 'vue'
import type {
  LegacySummary_Serialize as LegacySummary,
  ShortcutOutcome,
  ImportedGame_Serialize as ImportedGame,
} from '../bindings'
import { formatDuration } from '../format'
import SummaryBox from './SummaryBox.vue'
import {
  CONFIG_DROP_REASONS,
  count,
  LEGACY_SKIP_REASONS,
  NO_SESSION_REASONS,
  PATH_ISSUES,
  SETTING_SKIP_REASONS,
  SETTINGS_PROBLEMS,
  SGDB_KEY_OUTCOMES,
  SHORTCUT_OUTCOMES,
  THEME_SKIP_REASONS,
} from './words'

const props = defineProps<{
  summary: LegacySummary
  /** What happened to v2's Startup shortcut (Windows only). */
  shortcut: ShortcutOutcome
  level: 2 | 3 | 4
}>()

const games = computed(() => props.summary.games)
const totalSeconds = computed(() => games.value.reduce((sum, game) => sum + game.total_seconds, 0))
const withoutSession = computed(() => games.value.filter((game) => !game.session).length)

const headline = computed(() =>
  games.value.length === 0
    ? 'No game was imported.'
    : `Imported ${count(games.value.length, 'game')}, with ${formatDuration(totalSeconds.value)} of playtime in all.`,
)

/** What is not as the user would expect for one game, in plain words. Empty for a game that came over whole. */
function notesOf(game: ImportedGame): string[] {
  const notes: string[] = []
  if (!game.session) {
    const why = game.no_session === null ? null : NO_SESSION_REASONS[game.no_session]
    notes.push(
      why === null || why === undefined
        ? 'all of its playtime is imported time'
        : `all of its playtime is imported time, because ${why}`,
    )
  }
  if (!game.launch_config && props.summary.launch_configs_supported) {
    const why = game.path_issue === null ? null : PATH_ISSUES[game.path_issue]
    notes.push(`no launch config${why === null || why === undefined ? '' : `: ${why}`}`)
  }
  if (!game.matcher) {
    notes.push(
      'no process matcher, so GTT counts no new playtime for it until you add one on its page',
    )
  }
  return notes
}

const gameLines = computed(() =>
  games.value.map((game) => ({
    id: game.id,
    name: game.name,
    time: formatDuration(game.total_seconds),
    notes: notesOf(game),
  })),
)

const skipped = computed(() =>
  props.summary.skipped.map((entry) => {
    const reason = LEGACY_SKIP_REASONS[entry.reason] ?? 'of a reason that GTT has no words for'
    const who =
      entry.name === null || entry.name === undefined
        ? `Entry ${entry.index + 1} (no usable name)`
        : entry.name
    return { key: entry.index, text: `${who} was skipped because ${reason}.` }
  }),
)

/** The save backup settings of v2 that were left out, one line each. */
const droppedConfigs = computed(() =>
  props.summary.backup_configs_dropped.map((entry) => {
    const who =
      entry.name === null || entry.name === undefined
        ? `Entry ${entry.index + 1} (no usable name)`
        : entry.name
    const reason = CONFIG_DROP_REASONS[entry.reason] ?? 'of a reason that GTT has no words for'
    return {
      key: entry.index,
      text: `The save backup settings of ${who} were left out, because ${reason}.`,
    }
  }),
)
const hasBackupNews = computed(
  () =>
    props.summary.backup_configs_added > 0 ||
    props.summary.backup_configs_already_set > 0 ||
    droppedConfigs.value.length > 0,
)

const settingsProblem = computed(() => {
  const status = props.summary.settings_status
  return status === 'imported' ? null : SETTINGS_PROBLEMS[status]
})
const settingsRead = computed(() => props.summary.settings_status === 'imported')
const skippedSettings = computed(() =>
  props.summary.settings_skipped.map((setting, index) => ({
    key: index,
    text: `“${setting.key}” was not imported: ${SETTING_SKIP_REASONS[setting.reason] ?? 'GTT has no words for the reason'}.`,
  })),
)
const skippedThemes = computed(() =>
  props.summary.themes_skipped.map((theme) => {
    const who =
      theme.name === null || theme.name === undefined ? `Theme ${theme.index + 1}` : theme.name
    return {
      key: theme.index,
      text: `${who} was not imported: ${THEME_SKIP_REASONS[theme.reason] ?? 'GTT has no words for the reason'}.`,
    }
  }),
)
const sgdbKey = computed(() => {
  const outcome = props.summary.sgdb_key
  return outcome === 'none' ? null : SGDB_KEY_OUTCOMES[outcome]
})
const shortcutText = computed(() =>
  props.shortcut === 'none' ? null : SHORTCUT_OUTCOMES[props.shortcut],
)
</script>

<template>
  <SummaryBox title="Import from Gameplay Time Tracker 2 finished" :level="level">
    <p role="status">{{ headline }}</p>

    <div v-if="games.length > 0">
      <p class="part-title">Playtime</p>
      <ul class="notes">
        <li>
          The playtime before each game's last session became imported time. It has no date, so it
          counts in the totals and not in the daily chart. The last session itself came over as a
          real session.
        </li>
        <li v-if="withoutSession > 0">
          For {{ count(withoutSession, 'game') }}, v2 had no usable last session, so all of the
          playtime is imported time.
        </li>
      </ul>
      <details class="games">
        <summary>Show the {{ count(games.length, 'imported game') }}</summary>
        <ul class="notes">
          <li v-for="line in gameLines" :key="line.id">
            {{ line.name }}: {{ line.time }}
            <span v-for="(note, index) in line.notes" :key="index" class="muted">
              ({{ note }})</span
            >
          </li>
        </ul>
      </details>
    </div>

    <div v-if="skipped.length > 0">
      <p class="part-title">Skipped</p>
      <ul class="notes">
        <li v-for="line in skipped" :key="line.key">{{ line.text }}</li>
      </ul>
    </div>

    <div v-if="hasBackupNews">
      <p class="part-title">Save backups</p>
      <ul class="notes">
        <li v-if="summary.backup_configs_added > 0">
          {{ count(summary.backup_configs_added, 'game') }} got save backup settings from the save
          folders of v2. Where v2 copied saves to an SFTP server after a session, GTT now takes a
          local snapshot after a session instead.
        </li>
        <li v-if="summary.backup_configs_already_set > 0">
          {{ count(summary.backup_configs_already_set, 'game') }} had save backup settings in GTT
          already, and kept them.
        </li>
        <li v-for="line in droppedConfigs" :key="line.key">{{ line.text }}</li>
      </ul>
    </div>

    <div>
      <p class="part-title">Settings and themes</p>
      <ul class="notes">
        <li v-if="settingsProblem">{{ settingsProblem }}</li>
        <template v-if="settingsRead">
          <li v-if="summary.settings_imported.length > 0">
            {{ count(summary.settings_imported.length, 'setting') }} imported:
            {{ summary.settings_imported.join(', ') }}.
          </li>
          <li v-else>No setting changed.</li>
          <li v-for="line in skippedSettings" :key="line.key">{{ line.text }}</li>
          <li v-if="summary.themes_imported.length > 0">
            {{ count(summary.themes_imported.length, 'theme') }} imported:
            {{ summary.themes_imported.join(', ') }}.
          </li>
          <li v-for="line in skippedThemes" :key="line.key">{{ line.text }}</li>
          <li v-if="summary.theme_colors_repaired > 0">
            {{ count(summary.theme_colors_repaired, 'color') }} in the themes could not be read, and
            took the built-in value.
          </li>
          <li v-if="summary.pinned_theme">Your theme of v2 is now the theme in use.</li>
          <li v-if="sgdbKey">{{ sgdbKey }}</li>
        </template>
      </ul>
    </div>

    <div>
      <p class="part-title">Good to know</p>
      <ul class="notes">
        <li v-if="!summary.launch_configs_supported">
          GTT made no launch configs: the programs of v2 are Windows paths, which cannot start here.
          A game is still counted while a program with its file name runs.
        </li>
        <li v-else-if="games.some((game) => game.launch_config)">
          GTT asks before it starts an imported launch config for the first time, so press Play once
          to confirm each game.
        </li>
        <li>
          The icons and hero images of v2 are not imported. GTT gets images for the imported games
          in the background: from SteamGridDB when you have saved a key, and otherwise a game shows
          the default images until you choose one.
        </li>
        <li v-if="summary.remote_password_left_behind">
          v2 stored an SFTP password in its settings.json. GTT did not import it and does not change
          that file, so the password is still there. Delete it from the file if you do not need it.
        </li>
        <li v-if="shortcutText">{{ shortcutText }}</li>
        <li>
          GTT only read the files of v2. It did not change or delete them. Version 2 has no
          installer: delete its folder when you no longer need it.
        </li>
      </ul>
    </div>
  </SummaryBox>
</template>

<style scoped>
.games summary {
  cursor: pointer;
}

/* The list of games is long: leave room between it and the summary line that opens it. */
.games[open] summary {
  margin-bottom: 0.5rem;
}
</style>
