<script setup lang="ts">
// Changes the display name (`PATCH /api/v1/me`). An empty name removes it, and the username shows instead.
import { ref } from 'vue'
import { updateMe } from '../api/endpoints'
import { useForm } from '../composables/useForm'
import { sessionState, setUser } from '../stores/session'
import StatusMessage from './StatusMessage.vue'
import TextField from './TextField.vue'

const name = ref(sessionState.user?.display_name ?? '')
const status = ref<string | null>(null)
const { formRef, busy, errors, formError, submit } = useForm(['display_name'])

async function onSubmit(): Promise<void> {
  status.value = null
  const saved = await submit(async () => {
    const user = await updateMe({ display_name: name.value.trim() === '' ? null : name.value })
    setUser(user)
    name.value = user.display_name ?? ''
  })
  if (saved) status.value = name.value === '' ? 'Display name removed.' : 'Display name saved.'
}
</script>

<template>
  <form ref="formRef" class="form" novalidate @submit.prevent="onSubmit">
    <TextField
      v-model="name"
      label="Display name"
      autocomplete="nickname"
      hint="Shown instead of your username. At most 64 characters. Leave it empty to remove it."
      :error="errors.display_name"
    />
    <p v-if="formError" class="alert" role="alert">{{ formError }}</p>
    <StatusMessage :message="status" />
    <div class="form-actions">
      <button type="submit" class="btn" :disabled="busy">Save display name</button>
    </div>
  </form>
</template>
