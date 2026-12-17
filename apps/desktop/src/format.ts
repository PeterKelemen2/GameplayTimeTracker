// Text for durations and dates. Pure functions, so they are easy to test.

const MINUTE = 60
const HOUR = 3600

const whole = (seconds: number): number =>
  Number.isFinite(seconds) ? Math.max(0, Math.floor(seconds)) : 0

/** Playtime for people: `12 h 5 m`, `5 m`, `< 1 m` or `0 m`. Seconds are not shown, so the text changes once a minute. */
export function formatDuration(totalSeconds: number): string {
  const seconds = whole(totalSeconds)
  if (seconds === 0) return '0 m'
  if (seconds < MINUTE) return '< 1 m'
  const hours = Math.floor(seconds / HOUR)
  const minutes = Math.floor((seconds % HOUR) / MINUTE)
  return hours > 0 ? `${hours} h ${minutes} m` : `${minutes} m`
}

/** The live clock of a running session: `h:mm:ss`. */
export function formatClock(totalSeconds: number): string {
  const seconds = whole(totalSeconds)
  const hours = Math.floor(seconds / HOUR)
  const minutes = String(Math.floor((seconds % HOUR) / MINUTE)).padStart(2, '0')
  const rest = String(seconds % MINUTE).padStart(2, '0')
  return `${hours}:${minutes}:${rest}`
}

const UNITS: readonly { unit: Intl.RelativeTimeFormatUnit; seconds: number }[] = [
  { unit: 'year', seconds: 365 * 24 * HOUR },
  { unit: 'month', seconds: 30 * 24 * HOUR },
  { unit: 'week', seconds: 7 * 24 * HOUR },
  { unit: 'day', seconds: 24 * HOUR },
  { unit: 'hour', seconds: HOUR },
  { unit: 'minute', seconds: MINUTE },
]

/**
 * A moment in the past as relative text (`3 days ago`, `yesterday`, `now`). Both arguments are Unix epoch
 * milliseconds. A moment in the future (clock skew) counts as now. `null` gives `Never`.
 */
export function formatRelative(
  timestampMs: number | null | undefined,
  nowMs: number,
  locale?: string,
): string {
  if (timestampMs === null || timestampMs === undefined) return 'Never'
  const ago = Math.max(0, Math.floor((nowMs - timestampMs) / 1000))
  const formatter = new Intl.RelativeTimeFormat(locale, { numeric: 'auto' })
  for (const { unit, seconds } of UNITS) {
    if (ago >= seconds) return formatter.format(-Math.floor(ago / seconds), unit)
  }
  return formatter.format(0, 'second')
}

const SIZE_UNITS = ['KB', 'MB', 'GB', 'TB'] as const

/**
 * A size for people: `512 bytes`, `1 byte`, `1.5 KB`, `2.0 MB`, `3.1 GB` (1 KB is 1024 bytes). The same words as
 * the native dialogs of the core, so a size reads the same on the page and in a dialog.
 */
export function formatBytes(bytes: number): string {
  const size = Number.isFinite(bytes) ? Math.max(0, Math.floor(bytes)) : 0
  if (size < 1024) return size === 1 ? '1 byte' : `${size} bytes`
  let value = size / 1024
  let unit = 0
  while (value >= 1024 && unit + 1 < SIZE_UNITS.length) {
    value /= 1024
    unit += 1
  }
  return `${value.toFixed(1)} ${SIZE_UNITS[unit]}`
}
