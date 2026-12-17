<script setup lang="ts">
// An admin sets a temporary password for a user. The user must change it at the next sign-in. The field gets the
// focus when the form opens, and Escape or Cancel closes it.
import { onMounted, ref } from 'vue'
import { fieldMessage } from '../messages'
import { passwordProblem } from '../validation'
import FormField from './FormField.vue'

defineProps<{ username: string; busy: boolean }>()
const emit = defineEmits<{ submit: [password: string]; cancel: [] }>()

const password = ref('')
const error = ref<string | null>(null)
const input = ref<HTMLInputElement | null>(null)

function onSubmit(): void {
  const problem = passwordProblem(password.value)
  error.value = problem ? fieldMessage('temporary_password', problem) : null
  if (problem === null) emit('submit', password.value)
  else input.value?.focus()
}

onMounted(() => input.value?.focus())
</script>

<template>
  <form class="form reset" novalidate @submit.prevent="onSubmit" @keydown.esc="emit('cancel')">
    <FormField
      v-slot="{ id, describedby, invalid }"
      :label="`Temporary password for ${username}`"
      hint="At least 12 characters. The user must change it at the next sign-in, and every session of the user ends."
      :error="error"
    >
      <input
        :id="id"
        ref="input"
        v-model="password"
        class="input"
        type="password"
        autocomplete="new-password"
        :aria-invalid="invalid ? 'true' : undefined"
        :aria-describedby="describedby"
      />
    </FormField>
    <div class="form-actions">
      <button type="submit" class="btn" :disabled="busy">Set temporary password</button>
      <button type="button" class="btn btn--quiet" @click="emit('cancel')">Cancel</button>
    </div>
  </form>
</template>

<style scoped>
.reset {
  padding-top: 0.5rem;
  border-top: 1px solid var(--color-border);
}
</style>
