<script setup lang="ts">
import ArrowLeftIcon from '@gtt/ui/icons/arrow-left.svg?component'
import { computed, ref, useId, watch } from 'vue'
import { useGames } from '../stores'
import { useCoarseNow } from '../stores/now'
import DailyChart from './DailyChart.vue'
import {
  civilDateOf,
  formatRange,
  RANGE_KINDS,
  rangeOf,
  stepAnchor,
  type CivilDate,
  type RangeKind,
} from './dates'
import { localTimeZone } from './timeZone'
import TotalsSection from './TotalsSection.vue'
import { useStats } from './useStats'
import { useWeekStart } from './weekStart'

// The stats page (frontend.md § Stats page, ADR 0022, ADR 0023): the all-time totals, and the daily chart of one
// range. A range is a week (from `stats.week_start`), a month or a year, and the buttons step to the one before or
// after. All of the date arithmetic is on civil dates (`dates.ts`); the core splits the sessions at the local
// midnights of the webview's time zone.

const games = useGames()
const weekStart = useWeekStart()
const now = useCoarseNow()
const ids = { game: useId() }

const KIND_LABELS: Record<RangeKind, string> = { week: 'Week', month: 'Month', year: 'Year' }

const kind = ref<RangeKind>('week')
/** A date inside the range, or `null` for the range that holds today, which follows the clock past midnight. */
const anchor = ref<CivilDate | null>(null)
const gameId = ref<string | null>(null)

/** What the date is now in the user's zone. The clock ticks once a minute, so it changes soon after midnight. */
const today = computed(() => civilDateOf(now.value, localTimeZone()))
const range = computed(() => rangeOf(kind.value, anchor.value ?? today.value, weekStart.value))
const rangeText = computed(() => formatRange(range.value))
/** The range holds today, so the Today button has nothing to do. */
const atToday = computed(() => range.value.from <= today.value && today.value <= range.value.to)
/** The range ends today or later: there is nothing after it to step to. */
const isNewest = computed(() => range.value.to >= today.value)

const stats = useStats(() => ({ ...range.value, gameId: gameId.value }))

function step(direction: -1 | 1): void {
  anchor.value = stepAnchor(range.value, direction)
}

// The select writes the id, and an empty text for every game.
const selectedGame = computed({
  get: () => gameId.value ?? '',
  set: (value: string) => (gameId.value = value === '' ? null : value),
})
const gameChoices = computed(() =>
  games.state.games.toSorted((a, b) => a.name.localeCompare(b.name)),
)

// A game that is gone from the library cannot stay the filter.
watch(
  () => games.state.games,
  (list) => {
    if (games.state.loaded && gameId.value !== null && !list.some((g) => g.id === gameId.value)) {
      gameId.value = null
    }
  },
)

const dailyMessage = computed(() => {
  const error = stats.state.dailyError
  if (error === null) return null
  // The core's text for this code names the rule that the input broke.
  if (error.code === 'validation.invalid') return error.message
  return `The daily chart could not be loaded. ${error.message}`
})
</script>

<template>
  <main class="page">
    <RouterLink class="back-link" to="library">
      <ArrowLeftIcon class="icon" />
      Library
    </RouterLink>
    <h1>Stats</h1>

    <TotalsSection
      :totals="stats.state.totals"
      :error="stats.state.totalsError"
      @retry="stats.reloadTotals"
    />

    <section class="panel" aria-labelledby="stats-daily">
      <h2 id="stats-daily">Playtime per day</h2>

      <div class="controls">
        <div class="controls__group" role="group" aria-label="Range">
          <button
            v-for="option in RANGE_KINDS"
            :key="option"
            type="button"
            :class="['btn', { 'btn--quiet': option !== kind }]"
            :aria-pressed="option === kind"
            @click="kind = option"
          >
            {{ KIND_LABELS[option] }}
          </button>
        </div>

        <div class="controls__group" role="group" aria-label="Move through time">
          <button type="button" class="btn btn--quiet" @click="step(-1)">
            Previous {{ kind }}
          </button>
          <p class="controls__range" role="status">{{ rangeText }}</p>
          <button type="button" class="btn btn--quiet" :disabled="isNewest" @click="step(1)">
            Next {{ kind }}
          </button>
          <button type="button" class="btn btn--quiet" :disabled="atToday" @click="anchor = null">
            Today
          </button>
        </div>

        <div class="field controls__game">
          <label class="field__label" :for="ids.game">Game</label>
          <select :id="ids.game" v-model="selectedGame" class="select">
            <option value="">All games</option>
            <option v-for="game in gameChoices" :key="game.id" :value="game.id">
              {{ game.name }}
            </option>
          </select>
        </div>
      </div>

      <p v-if="dailyMessage" class="alert" role="alert">
        {{ dailyMessage }}
        <button type="button" class="btn btn--quiet" @click="stats.reloadDaily">Try again</button>
      </p>
      <DailyChart
        v-if="stats.state.daily"
        :days="stats.state.daily.days"
        :week-start="weekStart"
        :today="today"
      />
      <p v-else-if="!dailyMessage" class="muted" role="status">Loading the chart…</p>
    </section>
  </main>
</template>

<style scoped>
.controls {
  display: flex;
  flex-wrap: wrap;
  align-items: flex-end;
  gap: 0.75rem 1.5rem;
}

.controls__group {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.5rem;
}

.controls__range {
  min-width: 12rem;
  text-align: center;
  font-weight: 600;
}

.controls__game {
  min-width: 12rem;
}
</style>
