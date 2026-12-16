<script setup lang="ts">
import { computed } from 'vue'
import { formatDuration } from '../format'
import type { IpcError } from '../ipc'
import type { StatsTotals } from '../models'
import { useActiveSessions, useGames, useNow } from '../stores'

// The all-time totals (`stats_totals`): every game, and their sum. The core counts ended sessions and the imported
// playtime. The running time is added here from the live clock, as the library cards do (desktop.md § Live clock).
// Imported time has no date, so it is in the totals but never in the daily chart, and the section says so.

const props = defineProps<{
  totals: StatsTotals | null
  error: IpcError | null
}>()
defineEmits<{ retry: [] }>()

const games = useGames()
const sessions = useActiveSessions()
const now = useNow()

function runningSeconds(gameId: string): number {
  const startedAt = sessions.startedAt(gameId)
  return startedAt === undefined ? 0 : Math.max(0, Math.floor((now.value - startedAt) / 1000))
}

const rows = computed(() =>
  (props.totals?.games ?? [])
    .map((entry) => ({
      id: entry.game_id,
      name: games.byId(entry.game_id)?.name ?? 'Unknown game',
      total: entry.total_seconds + runningSeconds(entry.game_id),
      imported: entry.imported_seconds,
    }))
    .toSorted((a, b) => b.total - a.total || a.name.localeCompare(b.name)),
)
const overall = computed(
  () =>
    (props.totals?.total_seconds ?? 0) +
    (props.totals?.games ?? []).reduce((sum, entry) => sum + runningSeconds(entry.game_id), 0),
)
const imported = computed(() => props.totals?.imported_seconds ?? 0)
</script>

<template>
  <section class="panel" aria-labelledby="stats-totals">
    <h2 id="stats-totals">All-time playtime</h2>

    <p v-if="error" class="alert" role="alert">
      The totals could not be loaded. {{ error.message }}
      <button type="button" class="btn btn--quiet" @click="$emit('retry')">Try again</button>
    </p>
    <p v-else-if="totals === null" class="muted" role="status">Loading the totals…</p>
    <template v-else>
      <p class="overall">
        <span class="muted">All games:</span>{{ ' ' }}
        <strong class="overall__value">{{ formatDuration(overall) }}</strong>
      </p>
      <p v-if="imported > 0" class="muted">
        This includes {{ formatDuration(imported) }} of imported playtime. Imported playtime has no
        date, so the totals count it and the chart below does not.
      </p>

      <p v-if="rows.length === 0" class="muted">No games yet.</p>
      <table v-else class="table">
        <caption class="visually-hidden">
          All-time playtime of each game
        </caption>
        <thead>
          <tr>
            <th scope="col">Game</th>
            <th scope="col">Total</th>
            <th scope="col">Imported</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="row in rows" :key="row.id">
            <th scope="row">{{ row.name }}</th>
            <td>{{ formatDuration(row.total) }}</td>
            <td :class="{ muted: row.imported === 0 }">
              {{ row.imported > 0 ? formatDuration(row.imported) : 'None' }}
            </td>
          </tr>
        </tbody>
      </table>
    </template>
  </section>
</template>

<style scoped>
.overall {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 0.25rem 0.75rem;
}

.overall__value {
  font-size: 1.5rem;
}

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

.table td {
  text-align: right;
  font-variant-numeric: tabular-nums;
}

.table thead th {
  border-bottom: 1px solid var(--color-text-muted);
  font-weight: 600;
}

.table thead th:not(:first-child) {
  text-align: right;
}
</style>
