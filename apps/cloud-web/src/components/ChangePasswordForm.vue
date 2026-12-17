<script setup lang="ts">
// Changes the password (`POST /api/v1/me/password`). While `must_change_password` is set (`forced`), the current
// password is the temporary one that an admin chose. The server signs out the user's other sessions.
import { ref } from 'vue'
import { changePassword } from '../api/endpoints'
import { useForm } from '../composables/useForm'
import { passwordChanged } from '../stores/session'
import { fieldMessage } from '../messages'
import { newPasswordErrors } from '../validation'
import StatusMessage from './StatusMessage.vue'
import TextField from './TextField.vue'

const props = defineProps<{ forced: boolean }>()
const emit = defineEmits<{ changed: [] }>()

const current = ref('')
const password = ref('')
const confirm = ref('')
const status = ref<string | null>(null)
const { formRef, busy, errors, formError, invalid, submit } = useForm([
  'current_password',
  'new_password',
  'confirm',
])

async function onSubmit(): Promise<void> {
  status.value = null
  const problems = newPasswordErrors(
    { password: password.value, confirm: confirm.value },
    { password: 'new_password', confirm: 'confirm' },
  )
  if (current.value === '') {
    problems.current_password = props.forced
      ? 'Enter the temporary password.'
      : 'Enter your current password.'
  } else if (!problems.new_password && password.value === current.value) {
    // The server refuses it too (ADR 0042).
    problems.new_password = fieldMessage('new_password', 'validation.password_unchanged')
  }
  if (Object.keys(problems).length > 0) {
    invalid(problems)
    return
  }
  const changed = await submit(async () => {
    await changePassword({ current_password: current.value, new_password: password.value })
    passwordChanged()
  })
  if (!changed) return
  current.value = password.value = confirm.value = ''
  status.value = 'Your password was changed. Your other sessions were signed out.'
  emit('changed')
}
</script>

<template>
  <form ref="formRef" class="form" novalidate @submit.prevent="onSubmit">
    <TextField
      v-model="current"
      type="password"
      :label="forced ? 'Temporary password' : 'Current password'"
      autocomplete="current-password"
      :error="errors.current_password"
    />
    <TextField
      v-model="password"
      type="password"
      label="New password"
      autocomplete="new-password"
      hint="At least 12 characters."
      :error="errors.new_password"
    />
    <TextField
      v-model="confirm"
      type="password"
      label="Confirm new password"
      autocomplete="new-password"
      :error="errors.confirm"
    />
    <p v-if="formError" class="alert" role="alert">{{ formError }}</p>
    <StatusMessage :message="status" />
    <div class="form-actions">
      <button type="submit" class="btn" :disabled="busy">Change password</button>
    </div>
  </form>
</template>
