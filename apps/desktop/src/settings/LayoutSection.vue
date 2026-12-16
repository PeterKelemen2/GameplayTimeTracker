<script setup lang="ts">
import { ref, useId } from 'vue'
import { toIpcError } from '../ipc'
import { LAYOUT_OPTIONS, useLayout, type Layout } from '../library/layout'
import { useSettings } from '../stores'

// The library layout (`ui.layout`, frontend.md § Layouts). The radios are controlled: a click does not check one.
// They show the stored value, so a layout that the core refuses leaves them as they were, and the new choice shows
// when the core has stored it (the same way as the theme picker).

const settings = useSettings()
const layout = useLayout()
const idBase = useId()
const ids = { legend: `${idBase}-legend` }
const busy = ref(false)
const error = ref<string | null>(null)

async function choose(event: Event, value: Layout): Promise<void> {
  event.preventDefault()
  if (value === layout.value || busy.value) return
  busy.value = true
  error.value = null
  try {
    await settings.set('ui.layout', value)
  } catch (thrown) {
    error.value = toIpcError(thrown).message
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <section class="panel" aria-labelledby="settings-layout">
    <h2 id="settings-layout">Layout</h2>
    <!-- Not a fieldset: the theme picker's tests find their radio group by `fieldset`. -->
    <div class="layouts" role="radiogroup" :aria-labelledby="ids.legend">
      <p :id="ids.legend" class="layouts__legend">How the library shows your games</p>
      <ul class="rows">
        <li v-for="option in LAYOUT_OPTIONS" :key="option.value" class="row">
          <input
            :id="`${idBase}-${option.value}`"
            type="radio"
            name="gtt-layout"
            :value="option.value"
            :checked="layout === option.value"
            :disabled="busy"
            :aria-describedby="`${idBase}-${option.value}-help`"
            @click="choose($event, option.value)"
          />
          <div class="row__main">
            <label class="layouts__name" :for="`${idBase}-${option.value}`">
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
.layouts__legend {
  margin-bottom: 0.5rem;
  font-weight: 600;
}

.layouts__name {
  font-weight: 600;
}
</style>
