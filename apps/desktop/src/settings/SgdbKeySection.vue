<script setup lang="ts">
import CheckIcon from '@gtt/ui/icons/check.svg?component'
import TrashIcon from '@gtt/ui/icons/trash.svg?component'
import { computed, onMounted, ref, useId } from 'vue'
import { commands, type SecretStatus_Serialize as SecretStatus } from '../bindings'
import { toIpcError, unwrap, type IpcError } from '../ipc'

// The user's SteamGridDB API key (desktop.md § Settings). The key goes to the core once, on Save, and never comes
// back: the core says only whether a key is stored and where. The input is cleared after a save.

const ids = { input: useId(), hint: useId(), error: useId() }

const status = ref<SecretStatus | null>(null)
const loadError = ref<IpcError | null>(null)
const key = ref('')
const busy = ref(false)
const error = ref<IpcError | null>(null)

const invalid = computed(() => error.value?.code === 'validation.invalid')
// A status that cannot be read (a refused secrets file, for example) can still be removed.
const canRemove = computed(() => status.value?.set === true || loadError.value !== null)

/** The core's messages for these codes are written for the user. Anything else gets a lead-in. */
const OWN_MESSAGES = new Set([
  'validation.invalid',
  'secrets.unavailable',
  'secrets.store_failed',
  'secrets.file_rejected',
])

function describe(failure: IpcError, lead: string): string {
  return OWN_MESSAGES.has(failure.code) ? failure.message : `${lead} ${failure.message}`
}

async function load(): Promise<void> {
  try {
    status.value = await unwrap(commands.secretsSgdbKeyStatus())
    loadError.value = null
  } catch (thrown) {
    loadError.value = toIpcError(thrown)
  }
}

async function save(): Promise<void> {
  if (busy.value) return
  busy.value = true
  error.value = null
  try {
    status.value = await unwrap(commands.secretsSgdbKeySet(key.value))
    loadError.value = null
    key.value = ''
  } catch (thrown) {
    error.value = toIpcError(thrown)
  } finally {
    busy.value = false
  }
}

async function remove(): Promise<void> {
  if (busy.value) return
  busy.value = true
  error.value = null
  try {
    await unwrap(commands.secretsSgdbKeyClear())
    status.value = { set: false, storage: null }
    loadError.value = null
  } catch (thrown) {
    error.value = toIpcError(thrown)
  } finally {
    busy.value = false
  }
}

onMounted(load)
</script>

<template>
  <section class="panel sgdb" aria-labelledby="settings-sgdb">
    <h2 id="settings-sgdb">SteamGridDB</h2>
    <p class="muted">
      GTT can download icons and hero images from SteamGridDB with your own API key. To get a key,
      sign in on the SteamGridDB website, open your preferences and then the API page.
    </p>

    <p v-if="loadError" class="alert" role="alert">
      {{ describe(loadError, 'The key status could not be read.') }}
    </p>
    <template v-else-if="status">
      <p v-if="!status.set">No key is saved.</p>
      <p v-else-if="status.storage === 'keyring'">A key is saved in the system keyring.</p>
      <template v-else>
        <p>A key is saved in a file.</p>
        <p class="notice">
          No Secret Service (such as GNOME Keyring or KWallet) is running, so the key is in a file
          that only file permissions protect. Other programs that run as you can read it. Start a
          Secret Service and save the key again to move it into the keyring.
        </p>
      </template>
    </template>

    <form class="form" @submit.prevent="save">
      <div class="field">
        <label class="field__label" :for="ids.input">API key</label>
        <input
          :id="ids.input"
          v-model="key"
          type="password"
          class="input"
          autocomplete="off"
          autocapitalize="off"
          spellcheck="false"
          :aria-invalid="invalid"
          :aria-describedby="error ? `${ids.hint} ${ids.error}` : ids.hint"
        />
        <p :id="ids.hint" class="field__hint">
          Saving replaces the key that is saved now. GTT never shows a saved key.
        </p>
      </div>
      <p v-if="error" :id="ids.error" class="alert" role="alert">
        {{ describe(error, 'The key could not be changed.') }}
      </p>
      <div class="form-actions">
        <button type="submit" class="btn" :disabled="busy">
          <CheckIcon class="icon" />
          Save
        </button>
        <button type="button" class="btn btn--quiet" :disabled="busy || !canRemove" @click="remove">
          <TrashIcon class="icon" />
          Remove
        </button>
      </div>
    </form>
  </section>
</template>

<style scoped>
/* The panel spaces its children with a gap. */
.sgdb p {
  margin: 0;
}
</style>
