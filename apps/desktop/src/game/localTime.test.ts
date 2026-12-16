import { describe, expect, it } from 'vitest'
import { useTimeZone } from '../test/timezone'
import {
  browserOffsetAt,
  isoText,
  localDateText,
  localDateTimeFormatter,
  parseLocalDate,
  parseLocalTime,
  resolveLocal,
  type LocalDate,
  type LocalResolution,
  type LocalTime,
  type OffsetAt,
} from './localTime'

const HOUR = 3_600_000
const MINUTE = 60_000
const DAY = 24 * HOUR

/** A zone with one change of offset: `before` until `changeAt` (epoch ms), `after` from then on. */
const stepZone =
  (changeAt: number, before: number, after: number): OffsetAt =>
  (epochMs) =>
    epochMs < changeAt ? before : after

const PLUS_2: OffsetAt = () => 2 * HOUR
const MINUS_9_30: OffsetAt = () => -9.5 * HOUR
const PLUS_14: OffsetAt = () => 14 * HOUR

const at = (year: number, month: number, day: number): LocalDate => ({ year, month, day })
const clock = (hour: number, minute = 0): LocalTime => ({ hour, minute })

describe('parseLocalDate', () => {
  it('reads YYYY-MM-DD', () => {
    expect(parseLocalDate('2026-12-15')).toEqual(at(2026, 12, 15))
    expect(parseLocalDate('2000-01-01')).toEqual(at(2000, 1, 1))
  })

  it('knows the length of each month, and leap years', () => {
    expect(parseLocalDate('2028-02-29')).not.toBeNull()
    expect(parseLocalDate('2026-02-29')).toBeNull()
    expect(parseLocalDate('2100-02-29')).toBeNull() // A century year that is not divisible by 400.
    expect(parseLocalDate('2000-02-29')).not.toBeNull()
    expect(parseLocalDate('2026-04-31')).toBeNull()
    expect(parseLocalDate('2026-12-31')).not.toBeNull()
    expect(parseLocalDate('2026-02-30')).toBeNull()
  })

  it.each([
    '',
    ' ',
    '2026-12-15 ',
    ' 2026-12-15',
    '2026-12-15\n',
    '2026-1-5',
    '26-12-15',
    '12/15/2026',
    '2026-13-01',
    '2026-00-10',
    '2026-12-00',
    '2026-12-32',
    '2026-12-15T10:00',
    '٢٠٢٦-١٢-١٥', // Arabic-Indic digits.
    '２０２６-１２-１５', // Full-width digits.
    '2026-12-15\u0000',
    'x'.repeat(10_000),
  ])('refuses %j', (text) => {
    expect(parseLocalDate(text)).toBeNull()
  })
})

describe('parseLocalTime', () => {
  it('reads HH:MM, with or without zero seconds', () => {
    expect(parseLocalTime('21:30')).toEqual(clock(21, 30))
    expect(parseLocalTime('00:00')).toEqual(clock(0, 0))
    expect(parseLocalTime('23:59')).toEqual(clock(23, 59))
    expect(parseLocalTime('21:30:00')).toEqual(clock(21, 30))
  })

  it.each([
    '',
    '24:00',
    '12:60',
    '9:30',
    '09:5',
    '21:30:30',
    '21:30:00.000',
    '21.30',
    '2130',
    ' 21:30',
    '21:30\n',
    '-1:30',
    '٢١:٣٠',
    '21:30\u0000',
  ])('refuses %j', (text) => {
    expect(parseLocalTime(text)).toBeNull()
  })
})

describe('resolveLocal in a zone without changes', () => {
  it('turns a wall clock reading into one instant', () => {
    expect(resolveLocal(at(2026, 6, 15), clock(12, 0), PLUS_2)).toEqual({
      kind: 'single',
      epochMs: Date.UTC(2026, 5, 15, 10, 0),
    })
    expect(resolveLocal(at(2026, 6, 15), clock(0, 0), MINUS_9_30)).toEqual({
      kind: 'single',
      epochMs: Date.UTC(2026, 5, 15, 9, 30),
    })
  })

  it('crosses the date line and the year', () => {
    expect(resolveLocal(at(2027, 1, 1), clock(1, 0), PLUS_14)).toEqual({
      kind: 'single',
      epochMs: Date.UTC(2026, 11, 31, 11, 0),
    })
  })

  it('uses the webview zone by default', () => {
    const moment = new Date(2026, 6, 15, 13, 45)
    expect(resolveLocal(at(2026, 7, 15), clock(13, 45))).toEqual({
      kind: 'single',
      epochMs: moment.getTime(),
    })
    expect(browserOffsetAt(moment.getTime())).toBe(-moment.getTimezoneOffset() * MINUTE)
  })
})

describe('resolveLocal when the clocks go forward (a time that does not exist)', () => {
  // New York, 2026-03-08: at 07:00Z the clocks jump from 02:00 EST (UTC-5) to 03:00 EDT (UTC-4).
  const newYork = stepZone(Date.UTC(2026, 2, 8, 7, 0), -5 * HOUR, -4 * HOUR)
  const resolve = (hour: number, minute: number) =>
    resolveLocal(at(2026, 3, 8), clock(hour, minute), newYork)

  it('refuses every minute of the missing hour', () => {
    expect(resolve(2, 0)).toEqual({ kind: 'skipped' })
    expect(resolve(2, 30)).toEqual({ kind: 'skipped' })
    expect(resolve(2, 59)).toEqual({ kind: 'skipped' })
  })

  it('accepts the minute before and the minute after', () => {
    expect(resolve(1, 59)).toEqual({ kind: 'single', epochMs: Date.UTC(2026, 2, 8, 6, 59) })
    expect(resolve(3, 0)).toEqual({ kind: 'single', epochMs: Date.UTC(2026, 2, 8, 7, 0) })
  })

  it('accepts the same reading on the days around the change', () => {
    expect(resolveLocal(at(2026, 3, 7), clock(2, 30), newYork)).toEqual({
      kind: 'single',
      epochMs: Date.UTC(2026, 2, 7, 7, 30),
    })
    expect(resolveLocal(at(2026, 3, 9), clock(2, 30), newYork)).toEqual({
      kind: 'single',
      epochMs: Date.UTC(2026, 2, 9, 6, 30),
    })
  })

  it('handles a change at midnight: the date has no 00:00, and its first valid time is 01:00', () => {
    // São Paulo, 2018-11-04: at 03:00Z the clocks jump from 00:00 (UTC-3) to 01:00 (UTC-2).
    const saoPaulo = stepZone(Date.UTC(2018, 10, 4, 3, 0), -3 * HOUR, -2 * HOUR)
    expect(resolveLocal(at(2018, 11, 4), clock(0, 0), saoPaulo)).toEqual({ kind: 'skipped' })
    expect(resolveLocal(at(2018, 11, 4), clock(0, 59), saoPaulo)).toEqual({ kind: 'skipped' })
    expect(resolveLocal(at(2018, 11, 4), clock(1, 0), saoPaulo)).toEqual({
      kind: 'single',
      epochMs: Date.UTC(2018, 10, 4, 3, 0),
    })
    expect(resolveLocal(at(2018, 11, 3), clock(23, 59), saoPaulo)).toEqual({
      kind: 'single',
      epochMs: Date.UTC(2018, 10, 4, 2, 59),
    })
  })

  it('handles a half-hour change (Lord Howe: 02:00 to 02:30 on 2026-10-04)', () => {
    const lordHowe = stepZone(Date.UTC(2026, 9, 3, 15, 30), 10.5 * HOUR, 11 * HOUR)
    expect(resolveLocal(at(2026, 10, 4), clock(2, 0), lordHowe)).toEqual({ kind: 'skipped' })
    expect(resolveLocal(at(2026, 10, 4), clock(2, 29), lordHowe)).toEqual({ kind: 'skipped' })
    expect(resolveLocal(at(2026, 10, 4), clock(2, 30), lordHowe)).toEqual({
      kind: 'single',
      epochMs: Date.UTC(2026, 9, 3, 15, 30),
    })
    expect(resolveLocal(at(2026, 10, 4), clock(1, 59), lordHowe)).toEqual({
      kind: 'single',
      epochMs: Date.UTC(2026, 9, 3, 15, 29),
    })
  })

  it('refuses a whole day that a zone skips (Samoa, 2011-12-30)', () => {
    const samoa = stepZone(Date.UTC(2011, 11, 30, 10, 0), -10 * HOUR, 14 * HOUR)
    for (const hour of [0, 6, 12, 23]) {
      expect(resolveLocal(at(2011, 12, 30), clock(hour, 0), samoa)).toEqual({ kind: 'skipped' })
    }
    expect(resolveLocal(at(2011, 12, 29), clock(23, 59), samoa)).toEqual({
      kind: 'single',
      epochMs: Date.UTC(2011, 11, 30, 9, 59),
    })
    expect(resolveLocal(at(2011, 12, 31), clock(0, 0), samoa)).toEqual({
      kind: 'single',
      epochMs: Date.UTC(2011, 11, 30, 10, 0),
    })
  })
})

describe('resolveLocal when the clocks go back (a time that happens twice)', () => {
  // New York, 2026-11-01: at 06:00Z the clocks fall from 02:00 EDT (UTC-4) back to 01:00 EST (UTC-5).
  const newYork = stepZone(Date.UTC(2026, 10, 1, 6, 0), -4 * HOUR, -5 * HOUR)
  const resolve = (hour: number, minute: number) =>
    resolveLocal(at(2026, 11, 1), clock(hour, minute), newYork)

  it('takes the first of the two instants, the earlier one', () => {
    expect(resolve(1, 0)).toEqual({ kind: 'repeated', epochMs: Date.UTC(2026, 10, 1, 5, 0) })
    expect(resolve(1, 30)).toEqual({ kind: 'repeated', epochMs: Date.UTC(2026, 10, 1, 5, 30) })
    expect(resolve(1, 59)).toEqual({ kind: 'repeated', epochMs: Date.UTC(2026, 10, 1, 5, 59) })
  })

  it('accepts the minute before and the minute after as plain times', () => {
    expect(resolve(0, 59)).toEqual({ kind: 'single', epochMs: Date.UTC(2026, 10, 1, 4, 59) })
    expect(resolve(2, 0)).toEqual({ kind: 'single', epochMs: Date.UTC(2026, 10, 1, 7, 0) })
  })

  it('handles Europe (Berlin, 2026-10-25: 03:00 CEST falls back to 02:00 CET)', () => {
    const berlin = stepZone(Date.UTC(2026, 9, 25, 1, 0), 2 * HOUR, 1 * HOUR)
    expect(resolveLocal(at(2026, 10, 25), clock(2, 30), berlin)).toEqual({
      kind: 'repeated',
      epochMs: Date.UTC(2026, 9, 25, 0, 30),
    })
    expect(resolveLocal(at(2026, 10, 25), clock(3, 0), berlin)).toEqual({
      kind: 'single',
      epochMs: Date.UTC(2026, 9, 25, 2, 0),
    })
  })

  it('handles a half-hour change (Lord Howe: 02:00 falls back to 01:30 on 2026-04-05)', () => {
    const lordHowe = stepZone(Date.UTC(2026, 3, 4, 15, 0), 11 * HOUR, 10.5 * HOUR)
    expect(resolveLocal(at(2026, 4, 5), clock(1, 45), lordHowe)).toEqual({
      kind: 'repeated',
      epochMs: Date.UTC(2026, 3, 4, 14, 45),
    })
    expect(resolveLocal(at(2026, 4, 5), clock(1, 29), lordHowe)).toEqual({
      kind: 'single',
      epochMs: Date.UTC(2026, 3, 4, 14, 29),
    })
    expect(resolveLocal(at(2026, 4, 5), clock(2, 0), lordHowe)).toEqual({
      kind: 'single',
      epochMs: Date.UTC(2026, 3, 4, 15, 30),
    })
  })
})

describe('resolveLocal in the webview zone (America/New_York, 2026)', () => {
  useTimeZone('America/New_York')

  it('refuses a time in the hour that the clocks skip, and accepts its neighbours', () => {
    expect(resolveLocal(at(2026, 3, 8), clock(2, 30))).toEqual({ kind: 'skipped' })
    expect(resolveLocal(at(2026, 3, 8), clock(1, 59))).toEqual({
      kind: 'single',
      epochMs: Date.UTC(2026, 2, 8, 6, 59),
    })
    expect(resolveLocal(at(2026, 3, 8), clock(3, 0))).toEqual({
      kind: 'single',
      epochMs: Date.UTC(2026, 2, 8, 7, 0),
    })
  })

  it('takes the first instant of a repeated time, which is also what `new Date` takes', () => {
    const found = resolveLocal(at(2026, 11, 1), clock(1, 30))
    expect(found).toEqual({ kind: 'repeated', epochMs: Date.UTC(2026, 10, 1, 5, 30) })
    expect(new Date(2026, 10, 1, 1, 30).getTime()).toBe(Date.UTC(2026, 10, 1, 5, 30))
  })

  it('reads the offset of the zone at that instant, not the offset of today', () => {
    expect(resolveLocal(at(2026, 1, 15), clock(12, 0))).toEqual({
      kind: 'single',
      epochMs: Date.UTC(2026, 0, 15, 17, 0),
    })
    expect(resolveLocal(at(2026, 7, 15), clock(12, 0))).toEqual({
      kind: 'single',
      epochMs: Date.UTC(2026, 6, 15, 16, 0),
    })
  })

  it('shows the same instants in local text', () => {
    expect(localDateText(Date.UTC(2026, 10, 1, 5, 30))).toBe('2026-11-01')
    expect(localDateText(Date.UTC(2026, 10, 2, 4, 59))).toBe('2026-11-01') // 23:59 EST.
    expect(localDateText(Date.UTC(2026, 10, 2, 5, 0))).toBe('2026-11-02')
  })
})

/** The offset of an IANA zone, from `Intl`. It follows the tz database of this Node, not the machine's zone. */
function zoneOffsetAt(timeZone: string): OffsetAt {
  const format = new Intl.DateTimeFormat('en-US', {
    timeZone,
    hourCycle: 'h23',
    year: 'numeric',
    month: 'numeric',
    day: 'numeric',
    hour: 'numeric',
    minute: 'numeric',
    second: 'numeric',
  })
  return (epochMs) => {
    const parts = Object.fromEntries(
      format.formatToParts(epochMs).map((part) => [part.type, Number(part.value)]),
    ) as Record<string, number>
    const wall = Date.UTC(
      parts.year!,
      parts.month! - 1,
      parts.day!,
      parts.hour! % 24,
      parts.minute!,
      parts.second!,
    )
    return wall - Math.floor(epochMs / 1000) * 1000
  }
}

/**
 * Every wall clock minute around a change, resolved by `resolveLocal` and by brute force: walk the instants,
 * group them by the reading they show, and see how many show each reading. 0 is a skipped time, 2 a repeated one.
 * `wrong` lists the readings where the two disagree.
 */
function compare(timeZone: string, center: number) {
  const offsetAt = zoneOffsetAt(timeZone)
  const instantsByReading = new Map<number, number[]>()
  for (let t = center - 4 * DAY; t <= center + 4 * DAY; t += MINUTE) {
    const reading = t + offsetAt(t)
    instantsByReading.set(reading, [...(instantsByReading.get(reading) ?? []), t])
  }
  let skipped = 0
  let repeated = 0
  let checked = 0
  const wrong: { reading: string; found: LocalResolution; wanted: LocalResolution }[] = []
  for (let reading = center - 2 * DAY; reading <= center + 2 * DAY; reading += MINUTE) {
    const moment = new Date(reading)
    const date = at(moment.getUTCFullYear(), moment.getUTCMonth() + 1, moment.getUTCDate())
    const time = clock(moment.getUTCHours(), moment.getUTCMinutes())
    const instants = instantsByReading.get(reading) ?? []
    const found = resolveLocal(date, time, offsetAt)
    const first = Math.min(...instants)
    const wanted: LocalResolution =
      instants.length === 0
        ? { kind: 'skipped' }
        : instants.length === 1
          ? { kind: 'single', epochMs: first }
          : { kind: 'repeated', epochMs: first }
    if (JSON.stringify(found) !== JSON.stringify(wanted)) {
      wrong.push({ reading: `${timeZone} ${moment.toISOString()}`, found, wanted })
    }
    if (wanted.kind === 'skipped') skipped++
    if (wanted.kind === 'repeated') repeated++
    checked++
  }
  return { skipped, repeated, checked, wrong }
}

describe('resolveLocal against the real time zone database', () => {
  it.each([
    // [zone, instant of the change, minutes skipped, minutes repeated]
    ['America/New_York', Date.UTC(2026, 2, 8, 7, 0), 60, 0],
    ['America/New_York', Date.UTC(2026, 10, 1, 6, 0), 0, 60],
    ['Europe/Berlin', Date.UTC(2026, 2, 29, 1, 0), 60, 0],
    ['Europe/Berlin', Date.UTC(2026, 9, 25, 1, 0), 0, 60],
    ['Europe/London', Date.UTC(2026, 2, 29, 1, 0), 60, 0],
    ['Australia/Lord_Howe', Date.UTC(2026, 9, 3, 15, 30), 30, 0],
    ['Australia/Lord_Howe', Date.UTC(2026, 3, 4, 15, 0), 0, 30],
    ['Pacific/Apia', Date.UTC(2011, 11, 30, 10, 0), 24 * 60, 0],
    ['America/Sao_Paulo', Date.UTC(2018, 10, 4, 3, 0), 60, 0],
    ['Asia/Kolkata', Date.UTC(2026, 5, 1, 0, 0), 0, 0],
  ] as const)(
    '%s around %s: %i minutes skipped, %i repeated',
    (zone, center, skipped, repeated) => {
      const result = compare(zone, center)
      expect(result.checked).toBe(4 * 24 * 60 + 1)
      expect(result.skipped).toBe(skipped)
      expect(result.repeated).toBe(repeated)
    },
  )
})

describe('localDateText', () => {
  it('writes the local date with leading zeros', () => {
    expect(localDateText(new Date(2026, 0, 5, 23, 59).getTime())).toBe('2026-01-05')
    expect(localDateText(new Date(2026, 11, 31, 0, 0).getTime())).toBe('2026-12-31')
  })
})

describe('localDateTimeFormatter', () => {
  it('writes date and time in the given zone and locale', () => {
    const format = localDateTimeFormatter('en-GB', 'Europe/Berlin')
    expect(format(Date.UTC(2026, 11, 14, 20, 0))).toBe('14 Dec 2026, 21:00')
    expect(localDateTimeFormatter('en-GB', 'America/New_York')(Date.UTC(2026, 11, 14, 20, 0))).toBe(
      '14 Dec 2026, 15:00',
    )
  })

  it('shows the two readings of a repeated hour in the zone, an hour apart', () => {
    const format = localDateTimeFormatter('en-GB', 'America/New_York')
    expect(format(Date.UTC(2026, 10, 1, 5, 30))).toBe('1 Nov 2026, 01:30')
    expect(format(Date.UTC(2026, 10, 1, 6, 30))).toBe('1 Nov 2026, 01:30')
  })

  it('does not throw for an instant that no date can show', () => {
    const format = localDateTimeFormatter('en-GB', 'UTC')
    expect(format(Number.NaN)).toBe('unknown time')
    expect(format(8.64e15 + 1)).toBe('unknown time')
    expect(format(Number.MAX_SAFE_INTEGER)).toBe('unknown time')
    expect(format(Number.POSITIVE_INFINITY)).toBe('unknown time')
  })
})

describe('isoText', () => {
  it('gives ISO 8601, or null when no date can show the instant', () => {
    expect(isoText(Date.UTC(2026, 11, 14, 20, 0))).toBe('2026-12-14T20:00:00.000Z')
    expect(isoText(Number.NaN)).toBeNull()
    expect(isoText(8.64e15 + 1)).toBeNull()
  })
})
