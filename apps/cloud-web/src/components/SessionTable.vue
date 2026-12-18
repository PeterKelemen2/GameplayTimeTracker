<script setup lang="ts">
// A table of sessions: the start in the browser's local time, the duration, the source, the visibility and the
// device. The game column shows only when the sessions are of several games. Read-only.
import type { SessionListItem } from '../api/bindings'
import { formatDateTime, formatDuration, secondsBetween } from '../format'

defineProps<{
  sessions: readonly SessionListItem[]
  /** Game names by user game ID. */
  gameNames?: ReadonlyMap<string, string>
  /** Device names by device ID. */
  deviceNames: ReadonlyMap<string, string>
}>()

const SOURCES = {
  tracked: 'Tracked',
  manual: 'Manual',
  imported: 'Imported',
} as const

const sourceText = (source: string): string => (SOURCES as Record<string, string>)[source] ?? source
const visibilityText = (visibility: string): string =>
  visibility.charAt(0).toUpperCase() + visibility.slice(1).replace(/_/g, ' ')
</script>

<template>
  <div class="table-wrap">
    <table class="table">
      <caption class="visually-hidden">
        Sessions, newest first
      </caption>
      <thead>
        <tr>
          <th v-if="gameNames" scope="col">Game</th>
          <th scope="col">Started</th>
          <th scope="col">Duration</th>
          <th scope="col">Source</th>
          <th scope="col">Visibility</th>
          <th scope="col">Device</th>
        </tr>
      </thead>
      <tbody>
        <tr v-for="session in sessions" :key="session.id">
          <td v-if="gameNames">
            <RouterLink to="game" :params="{ id: session.user_game_id }">
              {{ gameNames.get(session.user_game_id) ?? 'Unknown game' }}
            </RouterLink>
          </td>
          <td>{{ formatDateTime(session.started_at) }}</td>
          <td>{{ formatDuration(secondsBetween(session.started_at, session.ended_at)) }}</td>
          <td>{{ sourceText(session.source) }}</td>
          <td>{{ visibilityText(session.visibility) }}</td>
          <td>
            {{ session.device_id ? (deviceNames.get(session.device_id) ?? 'Unknown device') : '—' }}
          </td>
        </tr>
      </tbody>
    </table>
  </div>
</template>

<style scoped>
.table-wrap {
  overflow-x: auto;
}

.table {
  width: 100%;
  border-collapse: collapse;
}

.table th,
.table td {
  padding: 0.375rem 0.75rem;
  text-align: left;
  font-weight: normal;
}

.table thead th {
  border-bottom: 1px solid var(--color-text-muted);
  font-weight: 600;
}

.table tbody tr {
  border-bottom: 1px solid var(--color-border);
}
</style>
