// Civil dates for the stats page: `YYYY-MM-DD` strings with no time and no zone. A range is a pair of civil dates
// that `stats_daily` takes as they are (ADR 0022), so all the arithmetic here runs on the calendar and never on
// instants: there is no DST in it, and no "86 400 seconds" anywhere.
//
// The only place that touches a time zone is `civilDateOf`, which tells what the date is *now* in a zone.

/** A date as `YYYY-MM-DD`. */
export type CivilDate = string

/** The values of `stats.week_start` (desktop.md § Settings). */
export const WEEK_STARTS = ['monday', 'saturday', 'sunday'] as const
export type WeekStart = (typeof WEEK_STARTS)[number]

/** What a new install uses. The core's registry has the same default. */
export const DEFAULT_WEEK_START: WeekStart = 'monday'

export function isWeekStart(value: unknown): value is WeekStart {
  return WEEK_STARTS.some((start) => start === value)
}

/** The kinds of range the page offers (frontend.md § Stats page). */
export const RANGE_KINDS = ['week', 'month', 'year'] as const
export type RangeKind = (typeof RANGE_KINDS)[number]

export interface DateRange {
  /** The first day, included. */
  from: CivilDate
  /** The last day, included. */
  to: CivilDate
}

const DAY_MS = 86_400_000
/** `Date.getUTCDay()` of each first day of a week. */
const WEEKDAY_OF_START: Record<WeekStart, number> = { sunday: 0, monday: 1, saturday: 6 }

const PATTERN = /^(\d{4})-(\d{2})-(\d{2})$/

/** The instant of 00:00 UTC of a civil date, or `null` when the text is no real date. */
function utcMs(date: CivilDate): number | null {
  const match = PATTERN.exec(date)
  if (!match) return null
  const [year, month, day] = [Number(match[1]), Number(match[2]), Number(match[3])]
  const value = new Date(0)
  value.setUTCFullYear(year, month - 1, day)
  // `Date` rolls 31 February over to March. A real date reads back the same.
  if (value.getUTCFullYear() !== year || value.getUTCMonth() !== month - 1) return null
  if (value.getUTCDate() !== day) return null
  return value.getTime()
}

export const isCivilDate = (date: string): boolean => utcMs(date) !== null

function fromUtcMs(ms: number): CivilDate {
  const value = new Date(ms)
  const year = String(value.getUTCFullYear()).padStart(4, '0')
  const month = String(value.getUTCMonth() + 1).padStart(2, '0')
  const day = String(value.getUTCDate()).padStart(2, '0')
  return `${year}-${month}-${day}`
}

function need(date: CivilDate): number {
  const ms = utcMs(date)
  if (ms === null) throw new RangeError(`Not a date: ${date}`)
  return ms
}

/** The date `days` after `date` (before it when negative). */
export const addDays = (date: CivilDate, days: number): CivilDate =>
  fromUtcMs(need(date) + days * DAY_MS)

/** 0 for Sunday to 6 for Saturday. */
export const weekdayOf = (date: CivilDate): number => new Date(need(date)).getUTCDay()

/** How many days from `from` to `to`, both included. 0 when `to` is before `from`. */
export const countDays = (from: CivilDate, to: CivilDate): number =>
  Math.max(0, Math.round((need(to) - need(from)) / DAY_MS) + 1)

/** Every date from `from` to `to`, both included, in order. */
export function eachDay({ from, to }: DateRange): CivilDate[] {
  return Array.from({ length: countDays(from, to) }, (_, i) => addDays(from, i))
}

/** The first day of the week that holds `date`. */
export function startOfWeek(date: CivilDate, weekStart: WeekStart): CivilDate {
  const back = (weekdayOf(date) - WEEKDAY_OF_START[weekStart] + 7) % 7
  return addDays(date, -back)
}

export function isWeekStartDay(date: CivilDate, weekStart: WeekStart): boolean {
  return weekdayOf(date) === WEEKDAY_OF_START[weekStart]
}

/** The first of the month that holds `date`. */
export const startOfMonth = (date: CivilDate): CivilDate => `${date.slice(0, 8)}01`

/** The last day of the month that holds `date`. */
export function endOfMonth(date: CivilDate): CivilDate {
  const year = Number(date.slice(0, 4))
  const month = Number(date.slice(5, 7))
  // Day 0 of the next month is the last day of this one.
  const last = new Date(0)
  last.setUTCFullYear(year, month, 0)
  return fromUtcMs(last.getTime())
}

/** The week, month or year that holds `anchor`. A week starts on `weekStart`. */
export function rangeOf(kind: RangeKind, anchor: CivilDate, weekStart: WeekStart): DateRange {
  if (kind === 'week') {
    const from = startOfWeek(anchor, weekStart)
    return { from, to: addDays(from, 6) }
  }
  if (kind === 'month') return { from: startOfMonth(anchor), to: endOfMonth(anchor) }
  const year = anchor.slice(0, 4)
  return { from: `${year}-01-01`, to: `${year}-12-31` }
}

/**
 * A date inside the range before or after `range`: the day before its first day, or the day after its last. The
 * page keeps that date as its anchor, so a step always lands on the neighboring week, month or year.
 */
export const stepAnchor = (range: DateRange, direction: -1 | 1): CivilDate =>
  direction < 0 ? addDays(range.from, -1) : addDays(range.to, 1)

// What the date is now, in a time zone.

const formatters = new Map<string, Intl.DateTimeFormat>()

/**
 * The civil date at `nowMs` in the IANA zone `timeZone`. An empty name means the webview's own zone. Throws a
 * `RangeError` for a name the engine does not know. The zone comes from `Intl` itself, so that does not happen in
 * practice.
 */
export function civilDateOf(nowMs: number, timeZone: string): CivilDate {
  let formatter = formatters.get(timeZone)
  if (formatter === undefined) {
    formatter = new Intl.DateTimeFormat('en-US', {
      timeZone: timeZone === '' ? undefined : timeZone,
      year: 'numeric',
      month: '2-digit',
      day: '2-digit',
    })
    formatters.set(timeZone, formatter)
  }
  const part = (type: string): string =>
    formatter.formatToParts(nowMs).find((p) => p.type === type)?.value ?? ''
  return `${part('year').padStart(4, '0')}-${part('month')}-${part('day')}`
}

// Text for dates. The words are English and the order is always day, month, year, like the rest of the UI's text.
// Only the names of weekdays and months come from `Intl`, in the locale of the system (`locale` is for tests).

const NAME_FORMATTERS = new Map<string, Intl.DateTimeFormat>()

/** The name of the weekday or the month of `date` (`Mon`, `December`), in the locale. */
function name(
  date: CivilDate,
  kind: 'weekday' | 'month',
  style: 'short' | 'long',
  locale?: string,
) {
  const key = `${locale ?? ''}|${kind}|${style}`
  let formatter = NAME_FORMATTERS.get(key)
  if (formatter === undefined) {
    formatter = new Intl.DateTimeFormat(locale, { [kind]: style, timeZone: 'UTC' })
    NAME_FORMATTERS.set(key, formatter)
  }
  // Noon, so no zone rule can move it to another day.
  return formatter.format(new Date(need(date) + DAY_MS / 2))
}

const dayOf = (date: CivilDate): number => Number(date.slice(8, 10))
const yearOf = (date: CivilDate): number => Number(date.slice(0, 4))

/** `Mon 14 Dec 2026`, for the table and the tooltips. */
export const formatDay = (date: CivilDate, locale?: string): string =>
  `${name(date, 'weekday', 'short', locale)} ${dayOf(date)} ${name(date, 'month', 'short', locale)} ${yearOf(date)}`

/** `Mon 14`, for the chart when it labels every day. */
export const formatDayShort = (date: CivilDate, locale?: string): string =>
  `${name(date, 'weekday', 'short', locale)} ${dayOf(date)}`

/** `14 Dec`, for the chart when it labels weeks. */
export const formatDayMonth = (date: CivilDate, locale?: string): string =>
  `${dayOf(date)} ${name(date, 'month', 'short', locale)}`

/** `Dec`, or `Jan 2027` with the year, for the chart when it labels months. */
export const formatMonthShort = (date: CivilDate, withYear: boolean, locale?: string): string =>
  withYear
    ? `${name(date, 'month', 'short', locale)} ${yearOf(date)}`
    : name(date, 'month', 'short', locale)

/**
 * A range in words: `1 to 30 November 2026`, `30 November to 6 December 2026` or
 * `28 December 2026 to 3 January 2027`. A one-day range is the day alone, as `14 December 2026`.
 */
export function formatRange({ from, to }: DateRange, locale?: string): string {
  const month = (date: CivilDate) => name(date, 'month', 'long', locale)
  const full = (date: CivilDate) => `${dayOf(date)} ${month(date)} ${yearOf(date)}`
  if (from === to) return full(from)
  if (yearOf(from) !== yearOf(to)) return `${full(from)} to ${full(to)}`
  if (from.slice(0, 7) !== to.slice(0, 7)) {
    return `${dayOf(from)} ${month(from)} to ${full(to)}`
  }
  return `${dayOf(from)} to ${full(to)}`
}
