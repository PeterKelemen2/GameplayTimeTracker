<script setup lang="ts">
import { computed, ref, useId } from 'vue'
import { commands, type CloudStatus_Serialize as CloudStatus } from '../bindings'
import { formatRelative } from '../format'
import { toIpcError, unwrap } from '../ipc'
import { useCoarseNow } from '../stores/now'
import ConnectForm from './ConnectForm.vue'
import { describeCloudError, describeSyncCode } from './errors'

// The connected account (frontend.md § Cloud section). The page never sees a token.
const props = defineProps<{ status: CloudStatus }>()
const emit = defineEmits<{ changed: [] }>()

const now = useCoarseNow()
const ids = { url: useId(), sync: useId() }
const busy = ref(false)
const error = ref<string | null>(null)
const notice = ref<string | null>(null)
const confirming = ref<'disconnect' | 'forget' | null>(null)
const changingUrl = ref(false)
const newUrl = ref('')

const statusText = computed(
  () =>
    ({
      active: 'Connected',
      needs_reauth: 'Needs re-pairing',
      disconnected: 'Disconnected',
    })[props.status.status],
)
const waiting = computed(() => {
  const n = props.status.pending_changes
  return `${n} ${n === 1 ? 'change' : 'changes'} waiting`
})
const canSync = computed(() => props.status.status === 'active')
const canForget = computed(() => props.status.status !== 'active')

async function run(action: () => Promise<void>, failure: string): Promise<boolean> {
  if (busy.value) return false
  busy.value = true
  error.value = null
  notice.value = null
  try {
    await action()
    return true
  } catch (thrown) {
    error.value = describeCloudError(toIpcError(thrown), failure)
    return false
  } finally {
    busy.value = false
  }
}

async function syncNow(): Promise<void> {
  await run(() => unwrap(commands.cloudSyncNow()).then(() => emit('changed')), 'The sync failed.')
}

async function setSessionSync(event: Event): Promise<void> {
  const input = event.target as HTMLInputElement
  const on = input.checked
  const done = await run(
    () => unwrap(commands.cloudSetSessionSync(on)).then(() => emit('changed')),
    'Session sync could not be changed.',
  )
  // The box shows what the core stored.
  if (!done) input.checked = props.status.session_sync === 'on'
}

async function uploadHistory(): Promise<void> {
  await run(async () => {
    const count = await unwrap(commands.cloudUploadHistory())
    notice.value = `${count} ${count === 1 ? 'session' : 'sessions'} queued for upload.`
    emit('changed')
  }, 'The history could not be queued.')
}

async function saveUrl(): Promise<void> {
  const done = await run(
    () => unwrap(commands.cloudAccountChangeUrl(newUrl.value)).then(() => emit('changed')),
    'The address could not be changed.',
  )
  if (done) {
    changingUrl.value = false
    newUrl.value = ''
    notice.value = 'The server address was changed.'
  }
}

async function confirmed(): Promise<void> {
  const what = confirming.value
  if (what === null) return
  const done = await run(
    () =>
      unwrap(what === 'disconnect' ? commands.cloudDisconnect() : commands.cloudForget()).then(() =>
        emit('changed'),
      ),
    what === 'disconnect' ? 'Disconnecting failed.' : 'Forgetting the server failed.',
  )
  if (done) confirming.value = null
}
</script>

<template>
  <div class="account">
    <dl class="facts">
      <div>
        <dt>Server</dt>
        <dd>{{ status.server_url }}</dd>
      </div>
      <div>
        <dt>Account</dt>
        <dd>{{ status.display_name }}</dd>
      </div>
      <div>
        <dt>Status</dt>
        <dd>{{ statusText }}</dd>
      </div>
      <div>
        <dt>Changes</dt>
        <dd>{{ waiting }}</dd>
      </div>
      <div>
        <dt>Last synced</dt>
        <dd>{{ formatRelative(status.last_synced_at, now) }}</dd>
      </div>
    </dl>

    <p v-if="status.plain_http" class="notice">
      This server uses plain http. Anyone on the network path can read what GTT sends. Use https
      when you can.
    </p>
    <template v-if="status.token_storage === 'file'">
      <p class="notice">
        No Secret Service (such as GNOME Keyring or KWallet) is running, so the token that connects
        this computer is stored in a file that only file permissions protect. Other programs that
        run as you can read it. Start a Secret Service and connect again to move it into the
        keyring.
      </p>
    </template>
    <p v-if="status.paused_reason" class="alert" role="alert">
      Sync is paused. {{ describeSyncCode(status.paused_reason) }}
    </p>
    <p v-else-if="status.last_error" class="alert" role="alert">
      The last sync failed. {{ describeSyncCode(status.last_error) }}
    </p>

    <div v-if="status.status !== 'active'" class="banner" role="group" aria-label="Pair again">
      <p>
        {{
          status.status === 'needs_reauth'
            ? 'The server no longer accepts this computer. Pair it again to continue the sync. Your changes stay in the queue.'
            : 'GTT is disconnected from the server. Your new sessions are not uploaded.'
        }}
      </p>
      <ConnectForm
        :stored-url="status.server_url"
        :label="status.status === 'needs_reauth' ? 'Re-pair' : 'Connect again'"
        @done="emit('changed')"
      />
    </div>

    <div class="toggle">
      <div class="toggle__row">
        <input
          :id="ids.sync"
          type="checkbox"
          :checked="status.session_sync === 'on'"
          :disabled="busy"
          @change="setSessionSync"
        />
        <label :for="ids.sync">Upload my sessions</label>
      </div>
    </div>

    <div class="form-actions">
      <button type="button" class="btn" :disabled="busy || !canSync" @click="syncNow">
        Sync now
      </button>
      <button type="button" class="btn" :disabled="busy || !canSync" @click="uploadHistory">
        Upload all history
      </button>
      <button
        type="button"
        class="btn btn--quiet"
        :disabled="busy"
        @click="changingUrl = !changingUrl"
      >
        Change address
      </button>
      <button
        v-if="status.status === 'active'"
        type="button"
        class="btn btn--quiet"
        :disabled="busy"
        @click="confirming = 'disconnect'"
      >
        Disconnect
      </button>
      <button
        v-if="canForget"
        type="button"
        class="btn btn--quiet"
        :disabled="busy"
        @click="confirming = 'forget'"
      >
        Forget server
      </button>
    </div>

    <form v-if="changingUrl" class="form" @submit.prevent="saveUrl">
      <div class="field">
        <label class="field__label" :for="ids.url">New server address</label>
        <input
          :id="ids.url"
          v-model="newUrl"
          class="input"
          type="text"
          inputmode="url"
          autocomplete="off"
          spellcheck="false"
          placeholder="https://gtt.example.com"
        />
        <p class="field__hint">
          The new address must use https and belong to the same server and account.
        </p>
      </div>
      <div class="form-actions">
        <button type="submit" class="btn" :disabled="busy">Save address</button>
        <button type="button" class="btn btn--quiet" @click="changingUrl = false">Cancel</button>
      </div>
    </form>

    <div v-if="confirming" class="confirm" role="group" aria-label="Confirm">
      <p v-if="confirming === 'disconnect'">
        Disconnect from {{ status.server_url }}? GTT stops uploading sessions. Your sessions, the
        game mappings and the {{ waiting }} stay on this computer.
      </p>
      <p v-else>
        Forget the server {{ status.server_url }}? GTT removes the account from this computer, with
        its game mappings and the {{ waiting }}. Nothing is deleted on the server.
      </p>
      <div class="form-actions">
        <button type="button" class="btn btn--negative" :disabled="busy" @click="confirmed">
          {{ confirming === 'disconnect' ? 'Disconnect' : 'Forget server' }}
        </button>
        <button type="button" class="btn btn--quiet" :disabled="busy" @click="confirming = null">
          Cancel
        </button>
      </div>
    </div>

    <p v-if="notice" class="notice" role="status">{{ notice }}</p>
    <p v-if="error" class="alert" role="alert">{{ error }}</p>
  </div>
</template>

<style scoped>
.account {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}
.account p {
  margin: 0;
}
.facts {
  display: grid;
  gap: 0.25rem;
  margin: 0;
}
.facts div {
  display: flex;
  gap: 0.75rem;
}
.facts dt {
  min-width: 8rem;
  font-weight: 600;
}
.facts dd {
  margin: 0;
  overflow-wrap: anywhere;
}
.banner,
.confirm {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
  padding: 1rem;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-md);
  background: var(--color-background);
}
.toggle__row {
  display: flex;
  align-items: center;
  gap: 0.5rem;
}
</style>
