<script setup lang="ts">
// What a JSON import did (desktop.md § Export, import and database backup, ADR 0024, ADR 0031): counts, what was
// skipped and why, the save backup settings that were left out, the games kept for their backups, and the notes that
// matter after an import. Every sentence is the UI's own words for a code of the core. The
// summary holds no name from the file, only the IDs' kinds and counts, and it is shown as text only.
import { computed } from 'vue'
import type { ImportKind, ImportSummary_Serialize as ImportSummary } from '../bindings'
import SummaryBox from './SummaryBox.vue'
import { CONFIG_DROP_REASONS, count, countOf, SKIP_REASONS, THEME_REPAIRS } from './words'

const props = defineProps<{ summary: ImportSummary; level: 2 | 3 | 4 }>()

const ROWS: readonly { kind: ImportKind; label: string }[] = [
  { kind: 'game', label: 'Games' },
  { kind: 'launch_config', label: 'Launch configs' },
  { kind: 'matcher', label: 'Process matchers' },
  { kind: 'session', label: 'Sessions' },
  { kind: 'theme', label: 'Themes' },
  { kind: 'backup_config', label: 'Save backup settings' },
]

const KEYS = {
  game: 'games',
  launch_config: 'launch_configs',
  matcher: 'matchers',
  session: 'sessions',
  theme: 'themes',
  backup_config: 'backup_configs',
} as const satisfies Record<ImportKind, keyof ImportSummary>

const rows = computed(() =>
  ROWS.map(({ kind, label }) => ({ label, counts: props.summary[KEYS[kind]] })),
)

const headline = computed(() =>
  props.summary.mode === 'replace'
    ? 'Your data was replaced with the contents of the file.'
    : 'The file was merged into your data.',
)

/** What a replace deleted before it imported, as one sentence. `null` for a merge. */
const deleted = computed(() => {
  const gone = props.summary.deleted
  if (gone === null || gone === undefined) return null
  const parts = [
    countOf(gone.games, 'game'),
    countOf(gone.sessions, 'session'),
    countOf(gone.launch_configs, 'launch_config'),
    countOf(gone.matchers, 'matcher'),
    countOf(gone.themes, 'theme'),
  ]
  return `Deleted before the import: ${parts.join(', ')}.`
})

/** Games that a replace kept, hidden, because they have save snapshots. */
const kept = computed(() => props.summary.deleted?.games_kept_for_backups ?? 0)
const keptCleared = computed(() => props.summary.kept_for_backups.length)

/** The save backup settings that were left out, grouped by reason. */
const dropped = computed(() => {
  const groups = new Map<string, number>()
  for (const entry of props.summary.backup_configs_dropped) {
    const reason =
      CONFIG_DROP_REASONS[entry.reason] ?? 'of a reason that this version of GTT has no words for'
    groups.set(reason, (groups.get(reason) ?? 0) + 1)
  }
  return [...groups.entries()].map(
    ([reason, n]) => `${countOf(n, 'backup_config')} left out, because ${reason}.`,
  )
})
const unlistedDropped = computed(() =>
  Math.max(
    0,
    props.summary.backup_configs_dropped_total - props.summary.backup_configs_dropped.length,
  ),
)

/** The skipped entries, grouped by kind and reason, in the order they first appear. */
const skipped = computed(() => {
  const groups = new Map<string, { kind: ImportKind; reason: string; n: number }>()
  for (const entry of props.summary.skipped) {
    const reason =
      SKIP_REASONS[entry.reason] ?? 'a reason that this version of GTT has no words for'
    const key = `${entry.kind}|${reason}`
    const group = groups.get(key)
    if (group) group.n += 1
    else groups.set(key, { kind: entry.kind, reason, n: 1 })
  }
  return [...groups.values()].map((g) => `${countOf(g.n, g.kind)} skipped: ${g.reason}.`)
})
const unlisted = computed(() =>
  Math.max(0, props.summary.skipped_total - props.summary.skipped.length),
)
/** The skipped setting keys of the file (made safe and cut by the core), then how many more there are. */
const skippedSettings = computed(() => {
  const more = props.summary.settings_skipped_total - props.summary.settings_skipped.length
  const keys = props.summary.settings_skipped.join(', ')
  return more > 0 ? `${keys} and ${more} more, not listed here` : keys
})
const unlistedRepairs = computed(() =>
  Math.max(0, props.summary.theme_repairs_total - props.summary.theme_repairs.length),
)

const launchNote = computed(() => {
  const n = props.summary.unconfirmed_launch_configs
  return n > 0
    ? `${countOf(n, 'launch_config')} added or changed. GTT asks before it starts each one for the first time, so press Play once to confirm it.`
    : 'GTT asks before it starts a launch config from an import for the first time.'
})
</script>

<template>
  <SummaryBox title="Import finished" :level="level">
    <p role="status">{{ headline }}</p>
    <p v-if="deleted">{{ deleted }}</p>
    <p v-if="kept > 0">
      {{ count(kept, 'game was', 'games were') }} kept, hidden, because
      {{ kept === 1 ? 'it has' : 'they have' }} save snapshots. Their snapshots and save backup
      settings are still there.
      <template v-if="keptCleared > 0">
        {{ keptCleared }} of them lost {{ keptCleared === 1 ? 'its' : 'their' }} link to a Gameplay
        Time Tracker 2 game or a SteamGridDB game, because a game of the file has it now.
      </template>
    </p>

    <table class="table">
      <caption class="visually-hidden">
        What the import did, by kind of entry
      </caption>
      <thead>
        <tr>
          <th scope="col">Entries</th>
          <th scope="col">New</th>
          <th scope="col">Changed</th>
          <th scope="col">Unchanged</th>
          <th scope="col">Skipped</th>
        </tr>
      </thead>
      <tbody>
        <tr v-for="row in rows" :key="row.label">
          <th scope="row">{{ row.label }}</th>
          <td>{{ row.counts.new }}</td>
          <td>{{ row.counts.changed }}</td>
          <td>{{ row.counts.unchanged }}</td>
          <td>{{ row.counts.skipped }}</td>
        </tr>
      </tbody>
    </table>

    <div v-if="skipped.length > 0 || unlisted > 0">
      <p class="part-title">Skipped</p>
      <ul class="notes">
        <li v-for="line in skipped" :key="line">{{ line }}</li>
        <li v-if="unlisted > 0">
          {{ count(unlisted, 'more entry', 'more entries') }} skipped, not listed here.
        </li>
      </ul>
    </div>

    <div v-if="summary.backup_configs_dropped_total > 0">
      <p class="part-title">Save backup settings left out</p>
      <p>The games were imported without them. Choose their save folders on each game's page.</p>
      <ul class="notes">
        <li v-for="line in dropped" :key="line">{{ line }}</li>
        <li v-if="unlistedDropped > 0">
          {{ count(unlistedDropped, 'more setting', 'more settings') }} left out, not listed here.
        </li>
      </ul>
    </div>

    <div v-if="summary.settings_changed.length > 0 || summary.settings_skipped_total > 0">
      <p class="part-title">Settings</p>
      <ul class="notes">
        <li v-if="summary.settings_changed.length > 0">
          {{ count(summary.settings_changed.length, 'setting') }} changed:
          {{ summary.settings_changed.join(', ') }}.
        </li>
        <li v-if="summary.settings_skipped_total > 0">
          {{ count(summary.settings_skipped_total, 'setting') }} in the file skipped, because this
          version of GTT does not know them or does not import them: {{ skippedSettings }}.
        </li>
      </ul>
    </div>

    <div v-if="summary.theme_repairs_total > 0">
      <p class="part-title">Theme repairs</p>
      <p>
        {{ count(summary.theme_repairs_total, 'value') }} in imported themes needed repair. GTT used
        the built-in value for each one:
      </p>
      <ul class="notes">
        <li v-for="(repair, index) in summary.theme_repairs" :key="index">
          <code>{{ repair.path }}</code> {{ THEME_REPAIRS[repair.code] }}
        </li>
        <li v-if="unlistedRepairs > 0">And {{ unlistedRepairs }} more, not listed here.</li>
      </ul>
    </div>

    <p class="part-title">Good to know</p>
    <ul class="notes">
      <li>{{ launchNote }}</li>
      <li>
        An export file holds the save backup settings, but never the snapshots themselves or the
        folder where GTT keeps them.
      </li>
      <li v-if="summary.games.new > 0">
        Imported games come without images. GTT gets them in the background, as for a new game.
      </li>
    </ul>
  </SummaryBox>
</template>

<style scoped>
.table {
  width: 100%;
  border-collapse: collapse;
}

.table th,
.table td {
  padding: 0.25rem 0.5rem;
  text-align: left;
  font-weight: normal;
  overflow-wrap: anywhere;
}

.table td,
.table thead th:not(:first-child) {
  text-align: right;
  font-variant-numeric: tabular-nums;
}

.table thead th {
  border-bottom: 1px solid var(--color-text-muted);
  font-weight: 600;
}
</style>
