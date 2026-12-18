<script setup lang="ts">
// One paired desktop: its facts, an inline rename, the two permission toggles and Revoke with a confirmation step in
// the row. A revoked device shows as revoked and has no controls. Every write goes through the client, which sends the
// CSRF header (ADR 0038).
import { computed, nextTick, ref, useId } from 'vue'
import type { Device } from '../api/bindings'
import { isApiError } from '../api/client'
import { revokeDevice, updateDevice } from '../api/endpoints'
import { formatDateTime } from '../format'
import { describeError } from '../messages'
import StatusMessage from './StatusMessage.vue'

const props = defineProps<{ device: Device }>()
const emit = defineEmits<{
  /** The server's answer to a change. */
  changed: [device: Device]
  /** The device is gone from the user's reach (revoked): the list loads again. */
  reload: []
}>()

const NAME_MAX = 64
const id = useId()
const revoked = computed(() => Boolean(props.device.revoked_at))
const renaming = ref(false)
const draft = ref('')
const nameError = ref<string | null>(null)
const confirming = ref(false)
const busy = ref(false)
const error = ref<string | null>(null)
const status = ref<string | null>(null)
const nameInput = ref<HTMLInputElement | null>(null)
const renameButton = ref<HTMLButtonElement | null>(null)

async function run(action: () => Promise<void>): Promise<boolean> {
  if (busy.value) return false
  busy.value = true
  error.value = status.value = null
  try {
    await action()
    return true
  } catch (thrown) {
    if (!isApiError(thrown)) throw thrown
    error.value = describeError(thrown)
    // The device was revoked elsewhere: the list shows the truth.
    if (thrown.code === 'devices.revoked') emit('reload')
    return false
  } finally {
    busy.value = false
  }
}

async function startRename(): Promise<void> {
  draft.value = props.device.name
  nameError.value = null
  renaming.value = true
  await nextTick()
  nameInput.value?.focus()
}

async function saveName(): Promise<void> {
  const name = draft.value.trim()
  if (name.length < 1 || [...name].length > NAME_MAX) {
    nameError.value = `The name needs 1 to ${NAME_MAX} characters.`
    return
  }
  nameError.value = null
  const ok = await run(async () => {
    emit('changed', await updateDevice(props.device.id, { name }))
  })
  if (ok) {
    renaming.value = false
    status.value = 'The device was renamed.'
    await nextTick()
    renameButton.value?.focus()
  }
}

async function toggle(field: 'can_upload' | 'can_download', value: boolean): Promise<void> {
  await run(async () => {
    emit('changed', await updateDevice(props.device.id, { [field]: value }))
  })
}

async function revoke(): Promise<void> {
  const ok = await run(async () => {
    await revokeDevice(props.device.id)
    emit('reload')
  })
  if (ok) confirming.value = false
}
</script>

<template>
  <li class="device panel">
    <div class="device__head">
      <template v-if="renaming">
        <form class="device__rename" @submit.prevent="saveName">
          <label :for="`${id}-name`" class="visually-hidden">Device name</label>
          <input
            :id="`${id}-name`"
            ref="nameInput"
            v-model="draft"
            class="input"
            type="text"
            :maxlength="NAME_MAX"
            :aria-invalid="nameError ? 'true' : undefined"
            :aria-describedby="nameError ? `${id}-name-error` : undefined"
          />
          <button type="submit" class="btn" :disabled="busy">Save name</button>
          <button type="button" class="btn btn--quiet" :disabled="busy" @click="renaming = false">
            Cancel
          </button>
        </form>
        <p v-if="nameError" :id="`${id}-name-error`" class="field__error" role="alert">
          {{ nameError }}
        </p>
      </template>
      <template v-else>
        <h2 class="device__name">{{ device.name }}</h2>
        <span v-if="revoked" class="tag">Revoked</span>
        <span v-else class="tag">Active</span>
        <button
          v-if="!revoked"
          ref="renameButton"
          type="button"
          class="btn btn--quiet"
          :aria-label="`Rename ${device.name}`"
          @click="startRename"
        >
          Rename
        </button>
      </template>
    </div>

    <dl class="device__facts muted">
      <dt>Platform</dt>
      <dd>{{ device.platform ?? 'Unknown' }}</dd>
      <dt>Client version</dt>
      <dd>{{ device.client_version ?? 'Unknown' }}</dd>
      <dt>Last seen</dt>
      <dd>{{ device.last_seen ? formatDateTime(device.last_seen) : 'Never' }}</dd>
      <dt>Added</dt>
      <dd>{{ formatDateTime(device.created_at) }}</dd>
      <template v-if="revoked">
        <dt>Revoked</dt>
        <dd>{{ formatDateTime(device.revoked_at) }}</dd>
      </template>
    </dl>

    <template v-if="!revoked">
      <div class="device__toggles">
        <label>
          <input
            type="checkbox"
            :checked="device.can_upload"
            :disabled="busy"
            @change="toggle('can_upload', ($event.target as HTMLInputElement).checked)"
          />
          Can upload saves
        </label>
        <label>
          <input
            type="checkbox"
            :checked="device.can_download"
            :disabled="busy"
            @change="toggle('can_download', ($event.target as HTMLInputElement).checked)"
          />
          Can download saves
        </label>
      </div>
      <p class="muted">These permissions are enforced from the save-sync release on.</p>

      <div v-if="!confirming">
        <button
          type="button"
          class="btn btn--negative"
          :aria-label="`Revoke ${device.name}`"
          @click="confirming = true"
        >
          Revoke
        </button>
      </div>
      <div v-else class="device__confirm" role="group" :aria-label="`Revoke ${device.name}?`">
        <p>
          Revoke {{ device.name }}? It stops syncing at once, and it must be paired again to
          connect.
        </p>
        <button type="button" class="btn btn--negative" :disabled="busy" @click="revoke">
          Yes, revoke
        </button>
        <button type="button" class="btn btn--quiet" :disabled="busy" @click="confirming = false">
          Keep
        </button>
      </div>
    </template>

    <p v-if="error" class="alert" role="alert">{{ error }}</p>
    <StatusMessage :message="status" />
  </li>
</template>

<style scoped>
.device {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}

.device__head {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.5rem 0.75rem;
}

.device__name {
  margin: 0;
  overflow-wrap: anywhere;
}

.device__rename {
  display: flex;
  flex: 1;
  flex-wrap: wrap;
  gap: 0.5rem;
}

.device__rename .input {
  flex: 1;
  min-width: 10rem;
}

.device__facts {
  display: grid;
  grid-template-columns: max-content 1fr;
  gap: 0.25rem 1rem;
  margin: 0;
}

.device__facts dd {
  margin: 0;
}

.device__toggles {
  display: flex;
  flex-wrap: wrap;
  gap: 0.5rem 1.5rem;
}

.device__confirm {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.5rem;
}

.device__confirm p {
  flex-basis: 100%;
  margin: 0;
}
</style>
