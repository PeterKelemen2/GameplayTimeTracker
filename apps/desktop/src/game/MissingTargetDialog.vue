<script setup lang="ts">
// The dialog that Play opens when the game's program is missing (`launcher.target_missing`, desktop.md § Launcher,
// "Missing executable"): Locate… opens the native file picker from Rust, which starts in the nearest folder that
// still exists. The page names only the launch config; it never supplies a path (ADR 0014). This dialog does not
// confirm a launch, so it can live in the page: launch confirmations stay native (ADR 0018).
import PlayIcon from '@gtt/ui/icons/play.svg?component'
import XIcon from '@gtt/ui/icons/x.svg?component'
import { nextTick, onBeforeUnmount, onMounted, ref, useId, watch } from 'vue'
import { commands, type MatcherSuggestion, type Relocated_Serialize } from '../bindings'
import { toIpcError, unwrap } from '../ipc'
import { describeError } from './errors'
import { matcherKindLabel } from './matcherKinds'

const props = defineProps<{
  /** The launch config whose program is missing, from the details of the failure. */
  configId: string
  /** The target as stored, shown as plain text (Vue escapes it). `null` if the page does not know it. */
  target: string | null
}>()
const emit = defineEmits<{
  /** Closes the dialog with nothing more to do. The parent puts the focus back on the Play button. */
  close: []
  /** The launch config or a matcher changed, so the game page must load the game again. */
  changed: []
  /** The program was located: the "not found" message on the page is out of date. */
  located: []
  /** Play now: start this launch config. The parent closes the dialog and calls `launcher_launch`. */
  play: [configId: string]
}>()

const titleId = useId()
const bodyId = useId()

const dialog = ref<HTMLElement | null>(null)
// The main button of each step. Only one step is shown at a time, so the other refs are empty.
const locateButton = ref<HTMLButtonElement | null>(null)
const updateButton = ref<HTMLButtonElement | null>(null)
const playButton = ref<HTMLButtonElement | null>(null)

const busy = ref(false)
const error = ref<string | null>(null)
/** The result of Locate…, once the user picked a program. */
const located = ref<Relocated_Serialize | null>(null)
/** The matcher changes still on offer. */
const suggestions = ref<MatcherSuggestion[]>([])
const checked = ref<Record<string, boolean>>({})
const updateErrors = ref<string[]>([])
const updatedCount = ref(0)

async function locate(): Promise<void> {
  if (busy.value) return
  busy.value = true
  error.value = null
  try {
    // `null`: the user closed the picker, or another one was open. The dialog stays as it was.
    const result = await unwrap(commands.launcherLocateViaPicker(props.configId))
    if (result === null) return
    located.value = result
    suggestions.value = result.suggestions
    // Offered with a check: the user unchecks what they do not want.
    checked.value = Object.fromEntries(result.suggestions.map((s) => [s.matcher_id, true]))
    emit('changed')
    emit('located')
  } catch (thrown) {
    error.value = describeError(toIpcError(thrown), 'The program could not be located.')
  } finally {
    busy.value = false
  }
}

const describe = (suggestion: MatcherSuggestion): string =>
  `${matcherKindLabel(suggestion.kind).toLowerCase()} matcher`

async function updateMatchers(): Promise<void> {
  if (busy.value) return
  busy.value = true
  updateErrors.value = []
  const failed: MatcherSuggestion[] = []
  let done = 0
  try {
    for (const suggestion of suggestions.value) {
      if (!checked.value[suggestion.matcher_id]) continue
      try {
        await unwrap(
          commands.processesUpdate(suggestion.matcher_id, { value: suggestion.new_value }),
        )
        done += 1
      } catch (thrown) {
        failed.push(suggestion)
        updateErrors.value.push(
          describeError(toIpcError(thrown), `The ${describe(suggestion)} could not be updated.`),
        )
      }
    }
    // What worked is done, and what the user unchecked is declined. A failed one stays, to try again.
    suggestions.value = failed
    updatedCount.value += done
    if (done > 0) emit('changed')
  } finally {
    busy.value = false
  }
  // The button that had the focus may be gone.
  await nextTick()
  focusMain()
}

function close(): void {
  if (!busy.value) emit('close')
}

const FOCUSABLE =
  'button:not(:disabled), input:not(:disabled), a[href], [tabindex]:not([tabindex="-1"])'

/** Escape closes. Tab stays inside the dialog: the rest of the page is behind it. */
function onKeydown(event: KeyboardEvent): void {
  if (event.key === 'Escape') {
    event.preventDefault()
    close()
    return
  }
  if (event.key !== 'Tab') return
  const root = dialog.value
  if (root === null) return
  const items = [...root.querySelectorAll<HTMLElement>(FOCUSABLE)]
  const first = items[0]
  const last = items[items.length - 1]
  if (first === undefined || last === undefined) {
    event.preventDefault()
    return
  }
  const active = document.activeElement
  const outside = !root.contains(active)
  if (event.shiftKey && (outside || active === first)) {
    event.preventDefault()
    last.focus()
  } else if (!event.shiftKey && (outside || active === last)) {
    event.preventDefault()
    first.focus()
  }
}

// Focus moves into the dialog when it opens, and to the main button of the next step when a step replaces
// the one that had it.
const focusMain = (): void =>
  (locateButton.value ?? updateButton.value ?? playButton.value)?.focus()
onMounted(() => {
  document.addEventListener('keydown', onKeydown)
  focusMain()
})
onBeforeUnmount(() => document.removeEventListener('keydown', onKeydown))
watch(located, async () => {
  await nextTick()
  focusMain()
})
</script>

<template>
  <div class="backdrop">
    <section
      ref="dialog"
      class="panel dialog"
      role="dialog"
      aria-modal="true"
      :aria-labelledby="titleId"
      :aria-describedby="bodyId"
    >
      <template v-if="located === null">
        <h2 :id="titleId">Program not found</h2>
        <div :id="bodyId" class="dialog__body">
          <p>
            GTT cannot find the program that starts this game. It may have been moved, renamed or
            deleted, or its drive is not connected.
          </p>
          <p v-if="target !== null" class="dialog__target">
            Stored location: <code>{{ target }}</code>
          </p>
          <p>Locate the program to play. GTT starts the one you choose from now on.</p>
        </div>
        <p v-if="error" class="alert" role="alert">{{ error }}</p>
        <div class="form-actions">
          <button ref="locateButton" type="button" class="btn" :disabled="busy" @click="locate">
            Locate…
          </button>
          <button type="button" class="btn btn--quiet" :disabled="busy" @click="close">
            <XIcon class="icon" />
            Cancel
          </button>
        </div>
      </template>

      <template v-else>
        <h2 :id="titleId">Program located</h2>
        <div :id="bodyId" class="dialog__body">
          <p class="dialog__target">GTT now starts <code>{{ located.config.target }}</code>.</p>
          <template v-if="suggestions.length > 0">
            <p>
              The program name or folder changed. These matchers still have the old values, so GTT
              may not recognise the running game. Update the ones you want.
            </p>
            <ul class="rows">
              <li
                v-for="(suggestion, index) in suggestions"
                :key="suggestion.matcher_id"
                class="row"
              >
                <input
                  :id="`${titleId}-matcher-${index}`"
                  v-model="checked[suggestion.matcher_id]"
                  type="checkbox"
                  class="dialog__check"
                  :disabled="busy"
                />
                <label :for="`${titleId}-matcher-${index}`" class="row__main">
                  <span>
                    Update the {{ describe(suggestion) }} from
                    <code>{{ suggestion.old_value }}</code> to
                    <code>{{ suggestion.new_value }}</code>
                  </span>
                </label>
              </li>
            </ul>
          </template>
          <p v-else-if="updatedCount > 0" role="status">Matchers updated.</p>
        </div>
        <p v-for="message in updateErrors" :key="message" class="alert" role="alert">
          {{ message }}
        </p>
        <div class="form-actions">
          <button
            v-if="suggestions.length > 0"
            ref="updateButton"
            type="button"
            class="btn"
            :disabled="busy || !suggestions.some((s) => checked[s.matcher_id])"
            @click="updateMatchers"
          >
            Update matchers
          </button>
          <button
            ref="playButton"
            type="button"
            class="btn btn--positive"
            :disabled="busy"
            @click="emit('play', configId)"
          >
            <PlayIcon class="icon" />
            Play now
          </button>
          <button type="button" class="btn btn--quiet" :disabled="busy" @click="close">
            <XIcon class="icon" />
            Close
          </button>
        </div>
      </template>
    </section>
  </div>
</template>

<style scoped>
/* A scrim made of the page's own background token, so every theme gets one that fits. */
.backdrop {
  position: fixed;
  inset: 0;
  z-index: 100;
  display: grid;
  place-items: center;
  padding: 1rem;
  background: color-mix(in srgb, var(--color-background) 70%, transparent);
}

.dialog {
  width: 100%;
  max-width: 36rem;
  max-height: 100%;
  overflow-y: auto;
  box-shadow: var(--shadow-raised);
}

.dialog__body {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}

.dialog__target {
  overflow-wrap: anywhere;
}

.dialog__check {
  flex: none;
  width: 1.25rem;
  height: 1.25rem;
  accent-color: var(--color-button);
}

label.row__main {
  cursor: pointer;
}
</style>
