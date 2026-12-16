<script setup lang="ts">
import { ref, useId } from 'vue'
import { toIpcError } from '../ipc'
import type { WeekStart } from '../stats/dates'
import { useWeekStart, WEEK_START_OPTIONS } from '../stats/weekStart'
import { useSettings } from '../stores'

// The first day of a week (`stats.week_start`, frontend.md § Settings page). Like the layout radios, these are
// controlled: a click does not check one. They show the stored value, so a choice that the core refuses leaves them
// as they were, and the new choice shows when the core has stored it.

const settings = useSettings()
const weekStart = useWeekStart()
const idBase = useId()
const ids = { legend: `${idBase}-legend` }
const busy = ref(false)
const error = ref<string | null>(null)

async function choose(event: Event, value: WeekStart): Promise<void> {
  event.preventDefault()
  if (value === weekStart.value || busy.value) return
  busy.value = true
  error.value = null
  try {
    await settings.set('stats.week_start', value)
  } catch (thrown) {
    error.value = toIpcError(thrown).message
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <section class="panel" aria-labelledby="settings-stats">
    <h2 id="settings-stats">Stats</h2>
    <div class="week-start" role="radiogroup" :aria-labelledby="ids.legend">
      <p :id="ids.legend" class="week-start__legend">The first day of the week on the stats page</p>
      <ul class="rows">
        <li v-for="option in WEEK_START_OPTIONS" :key="option.value" class="row">
          <input
            :id="`${idBase}-${option.value}`"
            type="radio"
            name="gtt-week-start"
            :value="option.value"
            :checked="weekStart === option.value"
            :disabled="busy"
            :aria-describedby="`${idBase}-${option.value}-help`"
            @click="choose($event, option.value)"
          />
          <div class="row__main">
            <label class="week-start__name" :for="`${idBase}-${option.value}`">
              {{ option.label }}
            </label>
            <p :id="`${idBase}-${option.value}-help`" class="muted">{{ option.help }}</p>
          </div>
        </li>
      </ul>
    </div>
    <p v-if="error" class="alert" role="alert">{{ error }}</p>
  </section>
</template>

<style scoped>
.week-start__legend {
  margin-bottom: 0.5rem;
  font-weight: 600;
}

.week-start__name {
  font-weight: 600;
}
</style>
