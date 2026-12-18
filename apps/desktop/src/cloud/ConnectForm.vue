<script setup lang="ts">
import { ref, useId } from 'vue'
import { commands, type ConnectOutcome_Serialize as ConnectOutcome } from '../bindings'
import { toIpcError, unwrap } from '../ipc'
import { describeCloudError } from './errors'

// Connect and Re-pair (ADR 0044). The page sends the typed text once; Rust normalizes it, checks the server and
// confirms in a native dialog that names the server. The page never builds an address and shows no confirmation
// of its own, except for `other_user`, which is about waiting changes and has no native dialog.
//
// There is no command that cancels a pairing. **Cancel** stops the page from waiting; the pairing ends when the
// user denies in the browser, when it times out, or when a new Connect replaces it.

const props = defineProps<{
  /** The stored address, for Re-pair and Connect again. Then the form has no fields. */
  storedUrl?: string
  /** The text of the button. */
  label: string
}>()
const emit = defineEmits<{ done: [] }>()

const ids = { url: useId(), device: useId(), hint: useId() }
const url = ref('')
const deviceName = ref('')
const phase = ref<'idle' | 'waiting' | 'other_user'>('idle')
const note = ref<string | null>(null)
const error = ref<string | null>(null)
const other = ref<{ pending: number; user: string } | null>(null)
let attempt = 0

function plural(count: number): string {
  return `${count} ${count === 1 ? 'change' : 'changes'}`
}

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
      phase.value = 'other_user'
      other.value = {
        pending: outcome.pending_changes,
        user: outcome.display_name
          ? `${outcome.display_name} (${outcome.username})`
          : outcome.username,
      }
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
  return run(() =>
    unwrap(
      commands.cloudConnectBegin(
        props.storedUrl ?? url.value,
        props.storedUrl ? '' : deviceName.value,
      ),
    ),
  )
}

function answer(confirm: boolean): Promise<void> {
  phase.value = 'waiting'
  return run(() => unwrap(commands.cloudConnectReplace(confirm)))
}

function cancel(): void {
  attempt += 1
  phase.value = 'idle'
  note.value =
    'Connection cancelled. If the browser page is still open, close it or deny the request.'
}
</script>

<template>
  <div class="connect">
    <template v-if="phase === 'idle'">
      <form class="form" @submit.prevent="connect">
        <template v-if="storedUrl === undefined">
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

    <div v-else-if="other" class="form" role="group" aria-label="Replace the server account">
      <p class="notice">
        You connected as <strong>{{ other.user }}</strong>, and this computer is paired with another
        account. If you replace it, {{ plural(other.pending) }} that
        {{ other.pending === 1 ? 'is' : 'are' }} still waiting for the old account will be dropped.
      </p>
      <div class="form-actions">
        <button type="button" class="btn" @click="answer(true)">Replace the account</button>
        <button type="button" class="btn btn--quiet" @click="answer(false)">
          Keep the old account
        </button>
      </div>
    </div>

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
