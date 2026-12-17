<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, useId } from 'vue'
import LinkButton from '../components/LinkButton.vue'
import { formatDuration } from '../format'
import LegacySummary from '../transfer/LegacySummary.vue'
import { count } from '../transfer/words'
import { useLegacyOffer } from './useLegacyOffer'

// The offer to import Gameplay Time Tracker 2 data (ADR 0027): a banner on the library, shown only when the core says
// so (`legacy_detect` returned `show_offer`). It has no wizard. **Import…** runs `legacy_import_detected`, and the
// core asks in a native dialog. **Not now** records the dismissal in the core, and the banner does not come back.
// After an import the summary replaces the banner. On Linux the core finds nothing, so nothing shows.

const emit = defineEmits<{ closed: [] }>()

const {
  detection,
  busy,
  error,
  done,
  check,
  stop,
  importNow: runImport,
  dismiss: runDismiss,
  closeSummary,
} = useLegacyOffer()
const textId = useId()
const root = ref<HTMLElement | null>(null)
const importButton = ref<HTMLButtonElement | null>(null)

onMounted(() => void check())
onBeforeUnmount(stop)

const found = computed(() => {
  const detected = detection.value
  if (detected === null) return null
  return detected.supported
    ? `Gameplay Time Tracker 2 data found: ${count(detected.games, 'game')}, ${formatDuration(detected.total_seconds)} of playtime.`
    : 'Gameplay Time Tracker data was found, but it is not in the format of version 2.0.0, so GTT cannot read it yet. Import… tells you what to do.'
})

async function importNow(): Promise<void> {
  await runImport()
  await nextTick()
  if (done.value !== null) {
    // The banner is gone: the focus goes to the summary, whose title is the first thing to read.
    root.value?.querySelector<HTMLElement>('h2')?.focus()
  } else {
    importButton.value?.focus()
  }
}

async function dismiss(): Promise<void> {
  if (await runDismiss()) emit('closed')
  else {
    await nextTick()
    importButton.value?.focus()
  }
}

function close(): void {
  closeSummary()
  emit('closed')
}
</script>

<template>
  <div v-if="detection || done" ref="root" class="legacy">
    <section v-if="done" class="legacy__done" aria-label="Gameplay Time Tracker 2 import">
      <LegacySummary :summary="done.summary" :shortcut="done.shortcut" :level="2" />
      <div class="form-actions">
        <button type="button" class="btn btn--quiet" @click="close">Close</button>
      </div>
    </section>
    <section v-else class="notice legacy__offer" :aria-labelledby="textId">
      <p :id="textId">{{ found }}</p>
      <p v-if="detection?.supported" class="muted">
        <template v-if="detection.has_settings">
          Importing also brings your settings and themes.
        </template>
        GTT asks you to confirm before it imports anything.
      </p>
      <div class="form-actions">
        <button ref="importButton" type="button" class="btn" :disabled="busy" @click="importNow">
          Import…
        </button>
        <button type="button" class="btn btn--quiet" :disabled="busy" @click="dismiss">
          Not now
        </button>
      </div>
    </section>
    <div v-if="error" class="alert" role="alert">
      <p>{{ error.message }}</p>
      <p v-if="error.releaseUrl">Release page: <code>{{ error.releaseUrl }}</code></p>
      <LinkButton v-if="error.link" :link="error.link" label="Open the release page" />
    </div>
  </div>
</template>

<style scoped>
.legacy {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}

.legacy__offer {
  display: flex;
  flex-direction: column;
  gap: 0.5rem;
}

.legacy__done {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}
</style>
