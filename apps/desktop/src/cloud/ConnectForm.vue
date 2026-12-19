<script setup lang="ts">
import { ref, useId } from 'vue'
import { commands, type ConnectOutcome_Serialize as ConnectOutcome } from '../bindings'
import { toIpcError, unwrap } from '../ipc'
import { describeCloudError } from './errors'

// Connect, Re-pair and Change address (ADR 0044). The page sends the typed text once; Rust normalizes it, checks
// the server and confirms in a native dialog that names the server. Change address is a new pairing with the new
// address. The page never builds an address and shows no confirmation of its own: for `other_user` it calls
// `cloud_connect_replace(true)`, and Rust asks in a native dialog that names the waiting changes.
//
// **Cancel** calls `cloud_connect_cancel`, which stops the loopback listener; the waiting command then returns
// `cancelled`.

const props = defineProps<{
  /** The stored address, for Re-pair and Connect again. Then the form has no fields. */
  storedUrl?: string
  /** Change address: one field for the new address, sent to `cloud_account_change_url`. */
  changeAddress?: boolean
  /** The text of the button. */
  label: string
}>()
const emit = defineEmits<{ done: [] }>()

const ids = { url: useId(), device: useId(), hint: useId() }
const url = ref('')
const deviceName = ref('')
const phase = ref<'idle' | 'waiting' | 'replacing'>('idle')
const note = ref<string | null>(null)
const error = ref<string | null>(null)
const other = ref<string | null>(null)
let attempt = 0

function show(outcome: ConnectOutcome): void {
  note.value = null
  switch (outcome.outcome) {
    case 'connected':
      phase.value = 'idle'
      emit('done')
      break
    case 'declined':
      phase.value = 'idle'
      note.value = 'Nothing was changed.'
      break
    case 'cancelled':
      phase.value = 'idle'
      note.value = 'Connection cancelled.'
      break
    case 'other_user':
      // The native dialog of `cloud_connect_replace` asks, naming the waiting changes; declining it keeps the old
      // account.
      other.value = outcome.display_name
        ? `${outcome.display_name} (${outcome.username})`
        : outcome.username
      phase.value = 'replacing'
      void run(() => unwrap(commands.cloudConnectReplace(true)))
      break
  }
}

async function run(start: () => Promise<ConnectOutcome>): Promise<void> {
  const mine = ++attempt
  error.value = null
  note.value = null
  try {
    const outcome = await start()
    // The user pressed Cancel, or started another attempt: this answer is old. A connect that went through still
    // shows in the status, which reloads on its own event.
    if (mine !== attempt) {
      if (outcome.outcome === 'connected') emit('done')
      return
    }
    show(outcome)
  } catch (thrown) {
    if (mine !== attempt) return
    phase.value = 'idle'
    error.value = describeCloudError(toIpcError(thrown), 'The connection failed.')
  }
}

function connect(): Promise<void> {
  if (phase.value !== 'idle') return Promise.resolve()
  phase.value = 'waiting'
  other.value = null
  if (props.changeAddress) return run(() => unwrap(commands.cloudAccountChangeUrl(url.value)))
  return run(() =>
    unwrap(
      commands.cloudConnectBegin(
        props.storedUrl ?? url.value,
        props.storedUrl ? '' : deviceName.value,
      ),
    ),
  )
}

function cancel(): void {
  attempt += 1
  phase.value = 'idle'
  void commands.cloudConnectCancel()
  note.value = 'Connection cancelled. You can close the browser page.'
}
</script>

<template>
  <div class="connect">
    <template v-if="phase === 'idle'">
      <form class="form" @submit.prevent="connect">
        <div v-if="changeAddress" class="field">
          <label class="field__label" :for="ids.url">New server address</label>
          <input
            :id="ids.url"
            v-model="url"
            class="input"
            type="text"
            inputmode="url"
            autocomplete="off"
            autocapitalize="off"
            spellcheck="false"
            placeholder="https://gtt.example.com"
            :aria-describedby="ids.hint"
          />
          <p :id="ids.hint" class="field__hint">
            The new address must use https. GTT opens it in your browser, and you sign in again. The
            address changes only after you approve this computer there.
          </p>
        </div>
        <template v-else-if="storedUrl === undefined">
          <div class="field">
            <label class="field__label" :for="ids.url">Server address</label>
            <input
              :id="ids.url"
              v-model="url"
              class="input"
              type="text"
              inputmode="url"
              autocomplete="off"
              autocapitalize="off"
              spellcheck="false"
              placeholder="https://gtt.example.com"
            />
          </div>
          <div class="field">
            <label class="field__label" :for="ids.device">Device name</label>
            <input
              :id="ids.device"
              v-model="deviceName"
              class="input"
              type="text"
              maxlength="64"
              autocomplete="off"
              placeholder="this computer’s name"
              :aria-describedby="ids.hint"
            />
            <p :id="ids.hint" class="field__hint">
              The server lists this computer under this name. Leave it empty to use the computer’s
              name.
            </p>
          </div>
        </template>
        <div class="form-actions">
          <button type="submit" class="btn">{{ label }}</button>
        </div>
      </form>
    </template>

    <div v-else-if="phase === 'waiting'" class="form" role="status">
      <p>Finish in your browser… Approve this computer on the server’s page.</p>
      <div class="form-actions">
        <button type="button" class="btn btn--quiet" @click="cancel">Cancel</button>
      </div>
    </div>

    <p v-else-if="phase === 'replacing'" class="notice" role="status">
      You signed in as <strong>{{ other }}</strong>, and this computer is paired with another
      account. Answer the dialog to replace it or to keep the old account.
    </p>

    <p v-if="note" class="muted" role="status">{{ note }}</p>
    <p v-if="error" class="alert" role="alert">{{ error }}</p>
  </div>
</template>

<style scoped>
.connect {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}
.connect p {
  margin: 0;
}
</style>
