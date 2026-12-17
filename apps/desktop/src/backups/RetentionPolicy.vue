<script setup lang="ts">
// One retention policy as the one sentence of the retention rule (desktop.md § Retention, ADR 0029):
// "Keep the newest [N] snapshots [and | or] snapshots newer than [X] days." An empty number is no limit.
import { useId } from 'vue'
import type { KeepRule } from '../models'
import { KEEP_DAYS_MAX, KEEP_LAST_MAX, type InputValue } from './settings'

defineProps<{
  /** "Automatic snapshots" or "Manual snapshots": the legend, and the start of each control's name. */
  title: string
  hint: string
  lastProblem?: string
  daysProblem?: string
  disabled: boolean
}>()
const last = defineModel<InputValue>('last', { required: true })
const days = defineModel<InputValue>('days', { required: true })
const rule = defineModel<KeepRule>('rule', { required: true })

const ids = {
  last: useId(),
  days: useId(),
  rule: useId(),
  lastError: useId(),
  daysError: useId(),
  hint: useId(),
}
</script>

<template>
  <fieldset class="policy" :disabled="disabled" :aria-describedby="ids.hint">
    <legend class="field__label">{{ title }}</legend>
    <div class="policy__body">
      <p class="policy__sentence">
        <span>Keep the newest</span>
        <label class="visually-hidden" :for="ids.last"
          >{{ title }}: how many newest snapshots to keep</label
        >
        <input
          :id="ids.last"
          v-model="last"
          type="number"
          min="1"
          :max="KEEP_LAST_MAX"
          step="1"
          inputmode="numeric"
          class="input policy__count"
          :aria-invalid="lastProblem !== undefined"
          :aria-describedby="lastProblem ? ids.lastError : undefined"
        />
        <span>snapshots</span>
        <label class="visually-hidden" :for="ids.rule"
          >{{ title }}: how the two limits combine</label
        >
        <select :id="ids.rule" v-model="rule" class="select policy__rule">
          <option value="and">and</option>
          <option value="or">or</option>
        </select>
        <span>snapshots newer than</span>
        <label class="visually-hidden" :for="ids.days"
          >{{ title }}: how many days to keep a snapshot</label
        >
        <input
          :id="ids.days"
          v-model="days"
          type="number"
          min="1"
          :max="KEEP_DAYS_MAX"
          step="1"
          inputmode="numeric"
          class="input policy__count"
          :aria-invalid="daysProblem !== undefined"
          :aria-describedby="daysProblem ? ids.daysError : undefined"
        />
        <span>days.</span>
      </p>
      <p :id="ids.hint" class="field__hint">{{ hint }}</p>
      <p v-if="lastProblem" :id="ids.lastError" class="alert" role="alert">{{ lastProblem }}</p>
      <p v-if="daysProblem" :id="ids.daysError" class="alert" role="alert">{{ daysProblem }}</p>
    </div>
  </fieldset>
</template>

<style scoped>
.policy {
  min-width: 0;
  margin: 0;
  padding: 0;
  border: 0;
}

.policy__body {
  display: flex;
  flex-direction: column;
  gap: 0.5rem;
}

.policy legend {
  padding: 0;
  margin-bottom: 0.25rem;
}

.policy__sentence {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.5rem;
}

.policy__count {
  width: 6rem;
}

.policy__rule {
  width: 5.5rem;
}
</style>
