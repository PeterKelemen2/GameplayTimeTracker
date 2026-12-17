<script setup lang="ts">
// A text, email or password input in a `FormField`. Other attributes (`autocomplete`, `name`, ...) go to the input.
import FormField from './FormField.vue'

defineOptions({ inheritAttrs: false })
defineProps<{
  label: string
  hint?: string
  error?: string | null
  type?: 'text' | 'email' | 'password' | 'number'
}>()
const model = defineModel<string | number>({ required: true })
</script>

<template>
  <FormField v-slot="{ id, describedby, invalid }" :label="label" :hint="hint" :error="error">
    <input
      v-bind="$attrs"
      :id="id"
      v-model="model"
      class="input"
      :type="type ?? 'text'"
      :aria-invalid="invalid ? 'true' : undefined"
      :aria-describedby="describedby"
    />
  </FormField>
</template>
