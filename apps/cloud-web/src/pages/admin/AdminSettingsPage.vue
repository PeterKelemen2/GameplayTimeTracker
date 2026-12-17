<script setup lang="ts">
// Admin: the registration mode (`closed`, `invite` or `open`). It needs the permission `server.settings`.
import { onMounted, ref } from 'vue'
import type { RegistrationMode } from '../../api/bindings'
import { isApiError } from '../../api/client'
import { getRegistration, setRegistration } from '../../api/endpoints'
import AdminNav from '../../components/AdminNav.vue'
import PageHeading from '../../components/PageHeading.vue'
import StatusMessage from '../../components/StatusMessage.vue'
import { useForm } from '../../composables/useForm'
import { describeError } from '../../messages'
import { patchServerInfo } from '../../stores/serverInfo'

const MODES: readonly { value: RegistrationMode; label: string; help: string }[] = [
  { value: 'closed', label: 'Closed', help: 'Only admins create accounts.' },
  {
    value: 'invite',
    label: 'Invite only',
    help: 'Anyone with a single-use invite link can create an account.',
  },
  { value: 'open', label: 'Open', help: 'Anyone who can reach this server can create an account.' },
]

const mode = ref<RegistrationMode | null>(null)
const saved = ref<RegistrationMode | null>(null)
const loadError = ref<string | null>(null)
const status = ref<string | null>(null)
const { busy, formError, submit } = useForm([])

async function load(): Promise<void> {
  try {
    saved.value = mode.value = (await getRegistration()).mode
    loadError.value = null
  } catch (thrown) {
    if (!isApiError(thrown)) throw thrown
    loadError.value = describeError(thrown)
  }
}

async function onSave(): Promise<void> {
  if (mode.value === null) return
  status.value = null
  const chosen = mode.value
  const done = await submit(async () => {
    const answer = await setRegistration({ mode: chosen })
    saved.value = mode.value = answer.mode
    // The login page reads the mode from the server info.
    patchServerInfo({ registration_mode: answer.mode })
  })
  if (done) status.value = 'The registration mode was saved.'
}

onMounted(load)
</script>

<template>
  <section class="page">
    <PageHeading>Registration</PageHeading>
    <AdminNav />
    <p v-if="loadError" class="alert" role="alert">
      {{ loadError }} <button type="button" class="btn btn--quiet" @click="load">Try again</button>
    </p>
    <form v-if="mode !== null" class="panel form" @submit.prevent="onSave">
      <fieldset class="modes">
        <legend>Who can create an account?</legend>
        <label v-for="option in MODES" :key="option.value" class="mode">
          <input v-model="mode" type="radio" name="registration-mode" :value="option.value" />
          <span>
            <span class="mode__label">{{ option.label }}</span>
            <span class="muted mode__help">{{ option.help }}</span>
          </span>
        </label>
      </fieldset>
      <p v-if="formError" class="alert" role="alert">{{ formError }}</p>
      <StatusMessage :message="status" />
      <div class="form-actions">
        <button type="submit" class="btn" :disabled="busy || mode === saved">Save</button>
      </div>
    </form>
    <p v-else-if="!loadError" class="muted">Loading…</p>
  </section>
</template>

<style scoped>
.modes {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
  margin: 0;
  padding: 0;
  border: 0;
}

.modes legend {
  margin-bottom: 0.5rem;
  padding: 0;
  font-weight: 600;
}

.mode {
  display: flex;
  align-items: flex-start;
  gap: 0.75rem;
}

.mode input {
  margin-top: 0.4rem;
}

.mode__label,
.mode__help {
  display: block;
}

.mode__label {
  font-weight: 600;
}
</style>
