// Dates in the user's locale and time zone.
const formatter = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' })

/** An RFC 3339 timestamp as local text. A value that is not a date comes back as it is. */
export function formatDateTime(value: string | null | undefined): string {
  if (!value) return ''
  const date = new Date(value)
  return Number.isNaN(date.getTime()) ? value : formatter.format(date)
}

const MINUTE = 60
const HOUR = 3600

/** Playtime for people: `12 h 5 m`, `5 m`, `< 1 m` or `0 m`. */
export function formatDuration(totalSeconds: number): string {
  const seconds = Number.isFinite(totalSeconds) ? Math.max(0, Math.floor(totalSeconds)) : 0
  if (seconds === 0) return '0 m'
  if (seconds < MINUTE) return '< 1 m'
  const hours = Math.floor(seconds / HOUR)
  const minutes = Math.floor((seconds % HOUR) / MINUTE)
  return hours > 0 ? `${hours} h ${minutes} m` : `${minutes} m`
}

/** The seconds between two RFC 3339 timestamps (0 when one is not a date or the order is wrong). */
export function secondsBetween(start: string, end: string): number {
  const seconds = (Date.parse(end) - Date.parse(start)) / 1000
  return Number.isFinite(seconds) ? Math.max(0, seconds) : 0
}

const dayFormatter = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' })

/** A `YYYY-MM-DD` calendar day as local text. It is read as a local date, so the zone never moves it. */
export function formatDay(day: string): string {
  const [y, m, d] = day.split('-').map(Number)
  if (!y || !m || !d) return day
  return dayFormatter.format(new Date(y, m - 1, d))
}

const pad = (n: number): string => String(n).padStart(2, '0')

/** A local calendar day as `YYYY-MM-DD`. */
export function localDay(date: Date): string {
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`
}

/** The browser's IANA time zone. */
export const browserTimeZone = (): string => Intl.DateTimeFormat().resolvedOptions().timeZone
