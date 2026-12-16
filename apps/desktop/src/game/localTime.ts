// Local date and time for the sessions part of the game page (frontend.md § Game page).
//
// The core stores a session as Unix epoch milliseconds. The page turns what the user types (a local date and a
// local time) into an epoch, and turns epochs back into local text. The zone is the webview's: the same one that
// `Date` and `Intl` use, so the page needs no zone setting and no tz database of its own.
//
// A local time is not always one instant. Twice a year it needs a decision:
//
//   - **A time that does not exist.** When the clocks go forward (02:00 becomes 03:00), 02:30 never happens. The
//     page refuses it and asks for another time. It does not shift the time: the user would add an hour that
//     they did not choose.
//   - **A time that happens twice.** When the clocks go back (03:00 becomes 02:00), 02:30 happens twice. The page
//     takes the first one, the earlier instant, and tells the user. That is also what `new Date(y, m, d, h, mi)` does.
//     The overlap rule of the core ([ADR 0025]) catches the case where that hour is already taken.
//
// `resolveLocal` finds the instants itself, so these two rules do not depend on how an engine's `Date` treats a
// skipped or repeated time.
//
// [ADR 0025]: ../../../../docs/decisions/0025-manual-sessions-and-session-deletion.md

const MINUTE_MS = 60_000
const DAY_MS = 86_400_000

/** The offset of a zone from UTC at an instant, in milliseconds east of UTC (+3 600 000 for UTC+1). */
export type OffsetAt = (epochMs: number) => number

/** The webview's own zone. Tests pass another `OffsetAt` to check a zone and a date on any machine. */
export const browserOffsetAt: OffsetAt = (epochMs) =>
  -new Date(epochMs).getTimezoneOffset() * MINUTE_MS

export interface LocalDate {
  year: number
  /** 1 to 12. */
  month: number
  day: number
}

export interface LocalTime {
  hour: number
  minute: number
}

const DAYS_IN_MONTH = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
const isLeapYear = (year: number): boolean =>
  (year % 4 === 0 && year % 100 !== 0) || year % 400 === 0
const daysInMonth = (year: number, month: number): number =>
  month === 2 && isLeapYear(year) ? 29 : (DAYS_IN_MONTH[month - 1] ?? 0)

/**
 * A date as `<input type="date">` gives it: `YYYY-MM-DD`, from 4 digits. A date that does not exist
 * (`2026-02-30`) gives `null`, and so does any other text.
 */
export function parseLocalDate(text: string): LocalDate | null {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(text)
  if (match === null) return null
  const year = Number(match[1])
  const month = Number(match[2])
  const day = Number(match[3])
  if (month < 1 || month > 12 || day < 1 || day > daysInMonth(year, month)) return null
  return { year, month, day }
}

/** A time as `<input type="time" step="60">` gives it: `HH:MM` (a `:00` for the seconds is accepted). */
export function parseLocalTime(text: string): LocalTime | null {
  const match = /^(\d{2}):(\d{2})(?::00)?$/.exec(text)
  if (match === null) return null
  const hour = Number(match[1])
  const minute = Number(match[2])
  return hour > 23 || minute > 59 ? null : { hour, minute }
}

/** The wall clock reading as if it were UTC. `Date.UTC` would turn the years 0 to 99 into 1900 to 1999. */
function wallClockMs(date: LocalDate, time: LocalTime): number {
  const moment = new Date(0)
  moment.setUTCFullYear(date.year, date.month - 1, date.day)
  moment.setUTCHours(time.hour, time.minute, 0, 0)
  return moment.getTime()
}

export type LocalResolution =
  /** Exactly one instant has this wall clock reading. */
  | { kind: 'single'; epochMs: number }
  /** The clocks go back: the reading happens twice. `epochMs` is the first, the earlier instant. */
  | { kind: 'repeated'; epochMs: number }
  /** The clocks go forward: nothing has this reading. */
  | { kind: 'skipped' }

/**
 * The instant at which a zone's wall clock reads `date` and `time`.
 *
 * It tries the offsets that the zone has a day before and a day after the reading, which bracket any one change of
 * offset, and keeps every instant whose own offset gives the reading back. One instant is the normal case, two is a
 * repeated time, none is a skipped one. Two changes within two days of each other are not handled.
 */
export function resolveLocal(
  date: LocalDate,
  time: LocalTime,
  offsetAt: OffsetAt = browserOffsetAt,
): LocalResolution {
  const wall = wallClockMs(date, time)
  const candidates = new Set([wall - offsetAt(wall - DAY_MS), wall - offsetAt(wall + DAY_MS)])
  const instants = [...candidates].filter((instant) => instant + offsetAt(instant) === wall)
  instants.sort((a, b) => a - b)
  const [first, second] = instants
  if (first === undefined) return { kind: 'skipped' }
  return second === undefined
    ? { kind: 'single', epochMs: first }
    : { kind: 'repeated', epochMs: first }
}

const two = (n: number): string => String(n).padStart(2, '0')

/** The local date of an instant as `YYYY-MM-DD`, for the date field's default and its `max`. */
export function localDateText(epochMs: number): string {
  const moment = new Date(epochMs)
  return `${String(moment.getFullYear()).padStart(4, '0')}-${two(moment.getMonth() + 1)}-${two(moment.getDate())}`
}

/**
 * Makes a function that writes an instant as local date and time (`Dec 15, 2026, 9:30 PM`), in the user's
 * locale. The formatter is made once, so a list of rows does not make one per row. An instant that no date can
 * show gives `unknown time` instead of an error.
 */
export function localDateTimeFormatter(
  locale?: string,
  timeZone?: string,
): (epochMs: number) => string {
  const format = new Intl.DateTimeFormat(locale, {
    dateStyle: 'medium',
    timeStyle: 'short',
    timeZone,
  })
  return (epochMs) => {
    try {
      return format.format(epochMs)
    } catch {
      return 'unknown time'
    }
  }
}

/** An instant as an ISO 8601 text for a `<time datetime>` attribute, or `null` if no date can show it. */
export function isoText(epochMs: number): string | null {
  const moment = new Date(epochMs)
  return Number.isNaN(moment.getTime()) ? null : moment.toISOString()
}
