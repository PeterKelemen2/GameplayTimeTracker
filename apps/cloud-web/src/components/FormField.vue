<script setup lang="ts">
// A label, an input and the messages under it. The input comes in the slot and takes the `id`, `invalid` and
// `describedby` values, so its label, hint and error are tied to it for screen readers. The error is `role="alert"`.
import { computed, useId } from 'vue'

const props = defineProps<{
  label: string
  hint?: string
  /** The message for an invalid field, or nothing. */
  error?: string | null
}>()

const id = useId()
const hintId = `${id}-hint`
const errorId = `${id}-error`
const describedby = computed(
  () =>
    [props.hint ? hintId : null, props.error ? errorId : null].filter(Boolean).join(' ') ||
    undefined,
)
</script>

<template>
  <div class="field">
    <label class="field__label" :for="id">{{ label }}</label>
    <slot :id="id" :describedby="describedby" :invalid="Boolean(error)" />
    <p v-if="hint" :id="hintId" class="field__hint">{{ hint }}</p>
    <p v-if="error" :id="errorId" class="field__error" role="alert">{{ error }}</p>
  </div>
</template>

<style scoped>
.field__error {
  padding-left: 0.5rem;
  border-left: 4px solid var(--color-button-negative);
  overflow-wrap: anywhere;
}
</style>
