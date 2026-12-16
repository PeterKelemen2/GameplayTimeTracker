<script setup lang="ts">
import type { NumberToken, PxToken } from '@gtt/ui/theme'
import { computed, useId } from 'vue'

// One `px` or `number` token: a range input inside the token's min, max and step, and the value beside it. A range
// input cannot hold a value outside its bounds, so there is nothing to refuse here; the check below is for a value
// that arrives some other way.

const props = defineProps<{ token: PxToken | NumberToken; modelValue: number }>()
const emit = defineEmits<{ 'update:modelValue': [value: number] }>()

const id = useId()
const shown = computed(() => `${props.modelValue}${props.token.kind === 'px' ? 'px' : ''}`)

function onInput(event: Event): void {
  const value = Number((event.target as HTMLInputElement).value)
  if (Number.isFinite(value) && value >= props.token.min && value <= props.token.max) {
    emit('update:modelValue', value)
  }
}
</script>

<template>
  <div class="field">
    <label class="field__label" :for="id">{{ token.label }}</label>
    <div class="range">
      <input
        :id="id"
        type="range"
        class="range__input"
        :min="token.min"
        :max="token.max"
        :step="token.step"
        :value="modelValue"
        :aria-valuetext="shown"
        @input="onInput"
      />
      <output class="range__value" :for="id">{{ shown }}</output>
    </div>
  </div>
</template>

<style scoped>
.range {
  display: flex;
  align-items: center;
  gap: 0.75rem;
  min-height: 2.5rem;
}

.range__input {
  flex: 1;
  min-width: 0;
  accent-color: var(--color-button);
}

.range__value {
  flex: none;
  min-width: 4rem;
  text-align: right;
  font-variant-numeric: tabular-nums;
}
</style>
