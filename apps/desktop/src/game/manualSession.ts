// The checks of the manual-session form, in the page, for a message that names the field and says what to do. They
// repeat the bounds of the core ([ADR 0025]), and the core still decides: the page may be out of date or hostile.
// A bound that the core refuses anyway comes back as `validation.invalid` with the field.
//
// Pure functions: the form passes in the text of its inputs and the clock.
//
// [ADR 0025]: ../../../../docs/decisions/0025-manual-sessions-and-session-deletion.md
import {
  browserOffsetAt,
  parseLocalDate,
  parseLocalTime,
  resolveLocal,
  type OffsetAt,
} from './localTime'

/** The longest manual session, in seconds: 7 days. */
export const MAX_DURATION_S = 604_800
/** The earliest year that a session may start in. The cloud's lower bound is 2000-01-01 ([ADR 0025]). */
export const EARLIEST_YEAR = 2000
export const MAX_HOURS = MAX_DURATION_S / 3600

/** What the user typed. */
export interface ManualInput {
  date: string
  time: string
  hours: string
  minutes: string
}

/** `start` is about the date and the time together, `duration` about the hours and the minutes together. */
export type StartField = 'date' | 'time' | 'start'
export type DurationField = 'hours' | 'minutes' | 'duration'

export interface Problem<Field extends string> {
  field: Field
  message: string
}

/** The start as an instant, or what is wrong with it. `note` says something that the user should know. */
export type StartResult =
  | { startedAt: number; note: string | null; problem?: undefined }
  | { problem: Problem<StartField>; startedAt?: undefined; note?: undefined }

export const REPEATED_NOTE =
  'This time happens twice that day, because the clocks go back. GTT uses the first one.'

const fail = (field: StartField, message: string): StartResult => ({
  problem: { field, message },
})

/** The local date and time as an instant. Only the date and the time count, not the length. */
export function resolveStart(
  input: Pick<ManualInput, 'date' | 'time'>,
  offsetAt: OffsetAt = browserOffsetAt,
): StartResult {
  const dateText = input.date.trim()
  const timeText = input.time.trim()
  if (dateText === '') return fail('date', 'Choose the start date.')
  const date = parseLocalDate(dateText)
  if (date === null) {
    return fail('date', 'Enter the start date as year-month-day, for example 2026-12-15.')
  }
  if (timeText === '') return fail('time', 'Choose the start time.')
  const time = parseLocalTime(timeText)
  if (time === null) {
    return fail('time', 'Enter the start time as hours:minutes, for example 21:30.')
  }
  if (date.year < EARLIEST_YEAR) {
    return fail('date', `The session cannot start before the year ${EARLIEST_YEAR}.`)
  }
  const resolved = resolveLocal(date, time, offsetAt)
  if (resolved.kind === 'skipped') {
    return fail(
      'start',
      'This time does not exist on that date, because the clocks go forward then. Choose another time.',
    )
  }
  return {
    startedAt: resolved.epochMs,
    note: resolved.kind === 'repeated' ? REPEATED_NOTE : null,
  }
}

/** A count of hours or minutes. An empty field counts as 0. Anything but digits gives `null`. */
function parseCount(text: string): number | null {
  const trimmed = text.trim()
  if (trimmed === '') return 0
  return /^\d{1,6}$/.test(trimmed) ? Number(trimmed) : null
}

export type DurationResult =
  | { durationS: number; problem?: undefined }
  | { problem: Problem<DurationField>; durationS?: undefined }

/** The length in whole seconds (the form works in whole minutes), from 1 minute to 7 days. */
export function resolveDuration(input: Pick<ManualInput, 'hours' | 'minutes'>): DurationResult {
  const hours = parseCount(input.hours)
  if (hours === null || hours > MAX_HOURS) {
    return {
      problem: { field: 'hours', message: `Hours must be a whole number from 0 to ${MAX_HOURS}.` },
    }
  }
  const minutes = parseCount(input.minutes)
  if (minutes === null || minutes > 59) {
    return {
      problem: { field: 'minutes', message: 'Minutes must be a whole number from 0 to 59.' },
    }
  }
  const durationS = (hours * 60 + minutes) * 60
  if (durationS === 0) {
    return {
      problem: {
        field: 'duration',
        message: 'Enter how long the session lasted: at least 1 minute.',
      },
    }
  }
  if (durationS > MAX_DURATION_S) {
    return {
      problem: {
        field: 'duration',
        message: `A session can last ${MAX_HOURS} hours (7 days) at most.`,
      },
    }
  }
  return { durationS }
}

export interface ManualCheck {
  start: Problem<StartField> | null
  duration: Problem<DurationField> | null
  /** What to send to the core. Set only when nothing is wrong. */
  value: { startedAt: number; durationS: number } | null
}

/**
 * Checks the whole form. Both parts are checked, so the user sees every problem at once. The session may not end
 * after `nowMs`: if it does, the start gets the message, as the core's `started_at` error does.
 */
export function checkManual(
  input: ManualInput,
  nowMs: number,
  offsetAt: OffsetAt = browserOffsetAt,
): ManualCheck {
  const start = resolveStart(input, offsetAt)
  const duration = resolveDuration(input)
  if (start.problem !== undefined || duration.problem !== undefined) {
    return { start: start.problem ?? null, duration: duration.problem ?? null, value: null }
  }
  if (start.startedAt + duration.durationS * 1000 > nowMs) {
    return {
      start: {
        field: 'start',
        message:
          'The session cannot end in the future. Choose an earlier start or a shorter session.',
      },
      duration: null,
      value: null,
    }
  }
  return {
    start: null,
    duration: null,
    value: { startedAt: start.startedAt, durationS: duration.durationS },
  }
}
