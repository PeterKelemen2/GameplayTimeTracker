<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, shallowRef } from 'vue'
import { commands, events, type UpdateStatus_Serialize as UpdateStatus } from '../bindings'
import { toIpcError, unwrap } from '../ipc'
import { listenAll } from '../stores/events'
import SettingToggle from './SettingToggle.vue'

// Updates (frontend.md § Settings page, ADR 0034): the check at start, and a check now. Rust does everything else: it
// asks in a native dialog before anything is installed, downloads the package, checks its signature and restarts the
// app. The page only shows the result, and the download from `update-status`. `declined` shows nothing: the user said
// Later, or another dialog was open.

/** What the section shows below the button. */
type CheckResult =
  | { kind: 'up_to_date' }
  | { kind: 'installing' }
  | { kind: 'opened_releases_page' }
  | { kind: 'failed'; message: string }

const busy = ref(false)
const result = shallowRef<CheckResult | null>(null)
const status = shallowRef<UpdateStatus | null>(null)

/** The share of the download as a whole percent, or `null` when the size is not known. */
const percent = computed(() => {
  const current = status.value
  if (!current || !current.total_bytes) return null
  return Math.min(100, Math.floor((current.done_bytes / current.total_bytes) * 100))
})

let stop: (() => void) | null = null
let unmounted = false
onMounted(async () => {
  const unlisten = await listenAll([
    events.updateStatus.listen((event) => {
      status.value = event.payload
    }),
  ])
  if (unmounted) unlisten()
  else stop = unlisten
})
onBeforeUnmount(() => {
  unmounted = true
  stop?.()
})

/** The core's messages for these codes are written for the user. Anything else gets a lead-in. */
const OWN_MESSAGES = new Set([
  'updates.check_failed',
  'updates.install_failed',
  'updates.bad_signature',
])

async function check(): Promise<void> {
  if (busy.value) return
  busy.value = true
  result.value = null
  status.value = null
  try {
    const outcome = await unwrap(commands.updatesCheck())
    result.value = outcome === 'declined' ? null : { kind: outcome }
  } catch (thrown) {
    const failure = toIpcError(thrown)
    const message = OWN_MESSAGES.has(failure.code)
      ? failure.message
      : `GTT could not check for updates. ${failure.message}`
    result.value = { kind: 'failed', message }
    status.value = null
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <section class="panel" aria-labelledby="settings-updates">
    <h2 id="settings-updates">Updates</h2>
    <SettingToggle
      setting-key="updates.check_on_start"
      label="Check for updates when GTT starts"
      help="GTT asks GitHub once at each start whether a new version is out. It sends no data about you. Nothing is installed unless you choose Install."
    />
    <div class="form-actions">
      <button type="button" class="btn" :disabled="busy" @click="check">Check for updates</button>
    </div>

    <div v-if="status?.state === 'downloading'" class="download" role="status">
      <p>Downloading the update<template v-if="percent !== null">: {{ percent }}%</template></p>
      <progress
        :value="status.done_bytes"
        :max="status.total_bytes ?? undefined"
        aria-label="Download of the update"
      />
    </div>
    <p
      v-else-if="status?.state === 'installing' || result?.kind === 'installing'"
      class="notice"
      role="status"
    >
      Installing the update. GTT closes and starts again.
    </p>
    <p v-else-if="result?.kind === 'up_to_date'" class="notice" role="status">
      You have the newest version.
    </p>
    <p v-else-if="result?.kind === 'opened_releases_page'" class="notice" role="status">
      The releases page opened in your web browser.
    </p>
    <p v-else-if="result?.kind === 'failed'" class="alert" role="alert">{{ result.message }}</p>
  </section>
</template>

<style scoped>
.download {
  display: flex;
  flex-direction: column;
  gap: 0.25rem;
}

.download progress {
  width: 100%;
}
</style>
