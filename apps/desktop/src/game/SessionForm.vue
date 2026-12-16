<script setup lang="ts">
// The form that adds a manual session (ADR 0025): a start (local date and time, whole minutes, in the past) and a
// length (hours and minutes). The page checks the input for a message that names the field. The core decides: it
// checks the bounds again and refuses a session that overlaps another one of this game.
import PlusIcon from '@gtt/ui/icons/plus.svg?component'
import { computed, nextTick, ref, useId } from 'vue'
import { commands } from '../bindings'
import { formatDuration } from '../format'
import { toIpcError, unwrap, type IpcError } from '../ipc'
import { useCoarseNow } from '../stores/now'
import { describeError, invalidField, overlapOf, type Overlap } from './errors'
import { EARLIEST_YEAR, checkManual, resolveStart, type Problem } from './manualSession'
import { localDateText, localDateTimeFormatter } from './localTime'

const props = defineProps<{ gameId: string }>()
const emit = defineEmits<{ added: [] }>()

const ids = {
  date: useId(),
  time: useId(),
  hours: useId(),
  minutes: useId(),
  startGroup: useId(),
  startError: useId(),
  startNote: useId(),
  durationGroup: useId(),
  durationError: useId(),
  formError: useId(),
}

const coarseNow = useCoarseNow()
const today = computed(() => localDateText(coarseNow.value))

const date = ref(localDateText(Date.now()))
const time = ref('')
const hours = ref<string | number>('')
const minutes = ref<string | number>('')
const busy = ref(false)

/** What is wrong with the start and with the length: from the page's checks, or from the core's `validation.invalid`. */
const startProblem = ref<Problem<string> | null>(null)
const durationProblem = ref<Problem<string> | null>(null)
/** An error that belongs to no field: an overlap, a game that is gone, or a failure of the core. */
const formError = ref<string | null>(null)
const added = ref<string | null>(null)

const startField = computed(() => startProblem.value?.field ?? null)
const durationField = computed(() => durationProblem.value?.field ?? null)
/** Each input is marked when its own field is wrong, or when the problem is about its whole part of the form. */
const dateInvalid = computed(() => startField.value === 'date' || startField.value === 'start')
const timeInvalid = computed(() => startField.value === 'time' || startField.value === 'start')
const hoursInvalid = computed(
  () => durationField.value === 'hours' || durationField.value === 'duration',
)
const minutesInvalid = computed(
  () => durationField.value === 'minutes' || durationField.value === 'duration',
)

const input = () => ({
  date: date.value,
  time: time.value,
  hours: String(hours.value),
  minutes: String(minutes.value),
})

/** Said while the user types, because the user cannot know it from the time: a time that happens twice. */
const startNote = computed(() => resolveStart(input()).note ?? null)

const dateInput = ref<HTMLInputElement | null>(null)
const timeInput = ref<HTMLInputElement | null>(null)
const hoursInput = ref<HTMLInputElement | null>(null)
const minutesInput = ref<HTMLInputElement | null>(null)

/** The first input that is marked wrong, so a keyboard or screen reader user lands on the problem. */
function focusFirstInvalid(): void {
  const first = [
    [dateInvalid.value, dateInput.value],
    [timeInvalid.value, timeInput.value],
    [hoursInvalid.value, hoursInput.value],
    [minutesInvalid.value, minutesInput.value],
  ].find(([invalid]) => invalid)
  ;(first?.[1] as HTMLInputElement | null | undefined)?.focus()
}

/** The overlap in words, with the times of the session in the way in the user's zone. */
function overlapMessage(overlap: Overlap): string {
  const format = localDateTimeFormatter()
  const kind = overlap.source === null ? 'a' : `a ${overlap.source}`
  const where =
    overlap.endedAt === null
      ? `that started at ${format(overlap.startedAt)} and is still running`
      : `from ${format(overlap.startedAt)} to ${format(overlap.endedAt)}`
  return `This time overlaps ${kind} session of this game, ${where}. Delete that session or choose another time.`
}

function showCoreError(error: IpcError): void {
  const overlap = overlapOf(error)
  if (overlap !== null) {
    formError.value = overlapMessage(overlap)
    return
  }
  const field = invalidField(error)
  // The core's field names: `started_at` is the date and the time, `duration_s` the hours and the minutes.
  if (field === 'started_at') {
    startProblem.value = { field: 'start', message: error.message }
  } else if (field === 'duration_s') {
    durationProblem.value = { field: 'duration', message: error.message }
  } else {
    formError.value = describeError(error, 'The session could not be added.')
  }
}

async function submit(): Promise<void> {
  if (busy.value) return
  startProblem.value = durationProblem.value = formError.value = added.value = null
  const check = checkManual(input(), Date.now())
  if (check.value === null) {
    startProblem.value = check.start
    durationProblem.value = check.duration
    await nextTick()
    focusFirstInvalid()
    return
  }
  busy.value = true
  try {
    const { startedAt, durationS } = check.value
    await unwrap(commands.sessionsAddManual(props.gameId, startedAt, durationS))
    added.value = `Session added: ${formatDuration(durationS)} from ${localDateTimeFormatter()(startedAt)}.`
    // Ready for the next one. The date stays, because sessions of one evening share it.
    time.value = ''
    hours.value = ''
    minutes.value = ''
    emit('added')
  } catch (thrown) {
    showCoreError(toIpcError(thrown))
    await nextTick()
    focusFirstInvalid()
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <form class="form" novalidate @submit.prevent="submit">
    <div class="form-row">
      <div
        class="group"
        role="group"
        :aria-labelledby="ids.startGroup"
        :aria-describedby="startProblem ? ids.startError : startNote ? ids.startNote : undefined"
      >
        <span :id="ids.startGroup" class="field__label">When it started (your local time)</span>
        <div class="group__fields">
          <div class="field">
            <label class="field__label" :for="ids.date">Start date</label>
            <input
              :id="ids.date"
              ref="dateInput"
              v-model="date"
              type="date"
              class="input"
              :min="`${EARLIEST_YEAR}-01-01`"
              :max="today"
              :aria-invalid="dateInvalid"
              :aria-describedby="startProblem ? ids.startError : undefined"
            />
          </div>
          <div class="field">
            <label class="field__label" :for="ids.time">Start time</label>
            <input
              :id="ids.time"
              ref="timeInput"
              v-model="time"
              type="time"
              step="60"
              class="input"
              :aria-invalid="timeInvalid"
              :aria-describedby="startProblem ? ids.startError : undefined"
            />
          </div>
        </div>
        <p v-if="startProblem" :id="ids.startError" class="alert" role="alert">
          {{ startProblem.message }}
        </p>
        <p v-else-if="startNote" :id="ids.startNote" class="field__hint">{{ startNote }}</p>
      </div>

      <div
        class="group"
        role="group"
        :aria-labelledby="ids.durationGroup"
        :aria-describedby="durationProblem ? ids.durationError : undefined"
      >
        <span :id="ids.durationGroup" class="field__label">How long it lasted</span>
        <div class="group__fields">
          <div class="field group__count">
            <label class="field__label" :for="ids.hours">Hours</label>
            <input
              :id="ids.hours"
              ref="hoursInput"
              v-model="hours"
              type="number"
              min="0"
              max="168"
              step="1"
              inputmode="numeric"
              class="input"
              :aria-invalid="hoursInvalid"
              :aria-describedby="durationProblem ? ids.durationError : undefined"
            />
          </div>
          <div class="field group__count">
            <label class="field__label" :for="ids.minutes">Minutes</label>
            <input
              :id="ids.minutes"
              ref="minutesInput"
              v-model="minutes"
              type="number"
              min="0"
              max="59"
              step="1"
              inputmode="numeric"
              class="input"
              :aria-invalid="minutesInvalid"
              :aria-describedby="durationProblem ? ids.durationError : undefined"
            />
          </div>
        </div>
        <p v-if="durationProblem" :id="ids.durationError" class="alert" role="alert">
          {{ durationProblem.message }}
        </p>
        <p v-else class="field__hint">From 1 minute to 7 days.</p>
      </div>
    </div>

    <p v-if="formError" :id="ids.formError" class="alert" role="alert">{{ formError }}</p>
    <div role="status">
      <p v-if="added" class="notice">{{ added }}</p>
    </div>
    <div class="form-actions">
      <button type="submit" class="btn" :disabled="busy">
        <PlusIcon class="icon" />
        Add session
      </button>
    </div>
  </form>
</template>

<style scoped>
.group {
  display: flex;
  flex-direction: column;
  gap: 0.5rem;
  min-width: 0;
}

.group__fields {
  display: flex;
  flex-wrap: wrap;
  gap: 0.75rem;
}

.group__count {
  width: 7rem;
}
</style>
