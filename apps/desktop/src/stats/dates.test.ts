import { describe, expect, it } from 'vitest'
import {
  addDays,
  civilDateOf,
  countDays,
  DEFAULT_WEEK_START,
  eachDay,
  endOfMonth,
  formatDay,
  formatDayMonth,
  formatDayShort,
  formatMonthShort,
  formatRange,
  isCivilDate,
  isWeekStart,
  isWeekStartDay,
  RANGE_KINDS,
  rangeOf,
  startOfMonth,
  startOfWeek,
  stepAnchor,
  WEEK_STARTS,
  weekdayOf,
  type RangeKind,
  type WeekStart,
} from './dates'

// 2026-12-31 is a Thursday.
const THURSDAY = '2026-12-31'

/** How many days the range of this kind has around `anchor`. */
function length(kind: RangeKind, anchor: string): number {
  const { from, to } = rangeOf(kind, anchor, 'monday')
  return countDays(from, to)
}

const rangeText = (from: string, to: string) => formatRange({ from, to }, 'en-US')

describe('isCivilDate', () => {
  it('accepts real dates in the exact form, and nothing else', () => {
    for (const date of ['2026-12-31', '2028-02-29', '2000-02-29', '0001-01-01']) {
      expect(isCivilDate(date)).toBe(true)
    }
    for (const date of [
      '',
      '2026-02-29', // Not a leap year.
      '2100-02-29', // A century that is not a leap year.
      '2026-13-01',
      '2026-00-10',
      '2026-04-31',
      '2026-1-1',
      '26-01-01',
      '2026-12-31T00:00:00Z',
      ' 2026-12-31',
      '2026-12-31\n',
      '2026/12/31',
      '2026-W52-4',
      '+2026-12-31',
      '2026-12-31; DROP TABLE game',
    ]) {
      expect(isCivilDate(date), `${date}`).toBe(false)
    }
  })
})

describe('isWeekStart', () => {
  it('accepts the three values of the core and nothing else', () => {
    expect(WEEK_STARTS).toEqual(['monday', 'saturday', 'sunday'])
    for (const value of WEEK_STARTS) expect(isWeekStart(value)).toBe(true)
    for (const value of ['Monday', 'friday', '', 'constructor', '__proto__', null, 1, ['monday']]) {
      expect(isWeekStart(value)).toBe(false)
    }
    expect(DEFAULT_WEEK_START).toBe('monday')
  })
})

describe('addDays', () => {
  it('crosses month and year boundaries in both directions', () => {
    expect(addDays('2026-12-31', 1)).toBe('2027-01-01')
    expect(addDays('2027-01-01', -1)).toBe('2026-12-31')
    expect(addDays('2026-11-30', 1)).toBe('2026-12-01')
    expect(addDays('2026-03-01', -1)).toBe('2026-02-28')
    expect(addDays('2028-03-01', -1)).toBe('2028-02-29')
    expect(addDays('2026-12-17', 0)).toBe('2026-12-17')
    expect(addDays('2026-01-01', 365)).toBe('2027-01-01')
    expect(addDays('2028-01-01', 366)).toBe('2029-01-01')
  })

  it('is not moved by the zone or the daylight saving time of the machine', () => {
    // Each of these dates has a 23 or 25 hour day somewhere on earth. The calendar does not care.
    expect(addDays('2026-03-29', 1)).toBe('2026-03-30') // Europe/Berlin, spring forward
    expect(addDays('2026-10-25', 1)).toBe('2026-10-26') // Europe/Berlin, fall back
    expect(addDays('2026-09-06', 1)).toBe('2026-09-07') // America/Santiago, no midnight
    expect(addDays('2026-04-04', 1)).toBe('2026-04-05') // Australia/Lord_Howe
  })

  it('throws for a text that is no date', () => {
    expect(() => addDays('2026-02-30', 1)).toThrow(RangeError)
    expect(() => addDays('', 1)).toThrow(RangeError)
  })
})

describe('weekdayOf and countDays', () => {
  it('gives 0 for Sunday to 6 for Saturday', () => {
    expect(weekdayOf(THURSDAY)).toBe(4)
    expect(weekdayOf('2026-12-27')).toBe(0)
    expect(weekdayOf('2026-12-26')).toBe(6)
  })

  it('counts both ends', () => {
    expect(countDays('2026-12-28', '2026-12-28')).toBe(1)
    expect(countDays('2026-12-28', '2027-01-03')).toBe(7)
    expect(countDays('2028-01-01', '2028-12-31')).toBe(366)
    expect(countDays('2026-01-01', '2026-12-31')).toBe(365)
    expect(countDays('2026-12-31', '2026-12-30')).toBe(0)
  })
})

describe('startOfWeek and isWeekStartDay', () => {
  it.each<[WeekStart, string]>([
    ['monday', '2026-12-28'],
    ['sunday', '2026-12-27'],
    ['saturday', '2026-12-26'],
  ])('a week that starts on %s holds Thursday 31 December from %s', (weekStart, first) => {
    expect(startOfWeek(THURSDAY, weekStart)).toBe(first)
    expect(isWeekStartDay(first, weekStart)).toBe(true)
    expect(isWeekStartDay(THURSDAY, weekStart)).toBe(false)
    // The first day is its own week's start, and the day before it belongs to the week before.
    expect(startOfWeek(first, weekStart)).toBe(first)
    expect(startOfWeek(addDays(first, -1), weekStart)).toBe(addDays(first, -7))
    expect(startOfWeek(addDays(first, 6), weekStart)).toBe(first)
  })
})

describe('startOfMonth and endOfMonth', () => {
  it('know the length of each month, leap years included', () => {
    expect(startOfMonth('2026-12-17')).toBe('2026-12-01')
    expect(endOfMonth('2026-12-17')).toBe('2026-12-31')
    expect(endOfMonth('2026-11-01')).toBe('2026-11-30')
    expect(endOfMonth('2026-02-10')).toBe('2026-02-28')
    expect(endOfMonth('2028-02-10')).toBe('2028-02-29')
    expect(endOfMonth('2100-02-10')).toBe('2100-02-28')
    expect(endOfMonth('2000-02-10')).toBe('2000-02-29')
  })
})

describe('rangeOf', () => {
  it('cuts a week at the week start, across a year boundary', () => {
    expect(rangeOf('week', THURSDAY, 'monday')).toEqual({ from: '2026-12-28', to: '2027-01-03' })
    expect(rangeOf('week', THURSDAY, 'sunday')).toEqual({ from: '2026-12-27', to: '2027-01-02' })
    expect(rangeOf('week', THURSDAY, 'saturday')).toEqual({ from: '2026-12-26', to: '2027-01-01' })
  })

  it('cuts a month and a year at the calendar', () => {
    expect(rangeOf('month', '2026-12-17', 'monday')).toEqual({
      from: '2026-12-01',
      to: '2026-12-31',
    })
    expect(rangeOf('month', '2028-02-29', 'monday')).toEqual({
      from: '2028-02-01',
      to: '2028-02-29',
    })
    expect(rangeOf('year', '2026-12-17', 'monday')).toEqual({
      from: '2026-01-01',
      to: '2026-12-31',
    })
  })

  it.each(RANGE_KINDS)('a %s holds its anchor and is at most 366 days', (kind) => {
    for (const weekStart of WEEK_STARTS) {
      for (const anchor of ['2026-01-01', '2026-12-31', '2028-02-29', '2028-12-31', '2027-03-15']) {
        const range = rangeOf(kind, anchor, weekStart)
        expect(range.from <= anchor && anchor <= range.to).toBe(true)
        expect(countDays(range.from, range.to)).toBeLessThanOrEqual(366)
        expect(isCivilDate(range.from) && isCivilDate(range.to)).toBe(true)
      }
    }
  })

  it('has 7 days in a week, 28 to 31 in a month, and 365 or 366 in a year', () => {
    expect(length('week', '2026-12-31')).toBe(7)
    expect(length('month', '2026-02-01')).toBe(28)
    expect(length('month', '2028-02-01')).toBe(29)
    expect(length('month', '2026-04-01')).toBe(30)
    expect(length('month', '2026-12-01')).toBe(31)
    expect(length('year', '2026-06-01')).toBe(365)
    expect(length('year', '2028-06-01')).toBe(366)
  })
})

describe('stepAnchor', () => {
  it('lands on the neighbor of a week, a month and a year', () => {
    const week = rangeOf('week', THURSDAY, 'monday')
    expect(rangeOf('week', stepAnchor(week, -1), 'monday')).toEqual({
      from: '2026-12-21',
      to: '2026-12-27',
    })
    expect(rangeOf('week', stepAnchor(week, 1), 'monday')).toEqual({
      from: '2027-01-04',
      to: '2027-01-10',
    })

    const month = rangeOf('month', '2027-03-15', 'monday')
    expect(rangeOf('month', stepAnchor(month, -1), 'monday')).toEqual({
      from: '2027-02-01',
      to: '2027-02-28',
    })
    expect(rangeOf('month', stepAnchor(month, 1), 'monday')).toEqual({
      from: '2027-04-01',
      to: '2027-04-30',
    })

    const year = rangeOf('year', '2028-06-01', 'monday')
    expect(rangeOf('year', stepAnchor(year, -1), 'monday')).toEqual({
      from: '2027-01-01',
      to: '2027-12-31',
    })
    expect(rangeOf('year', stepAnchor(year, 1), 'monday')).toEqual({
      from: '2029-01-01',
      to: '2029-12-31',
    })
  })

  it('walks back and forth over a year boundary without skipping or repeating a day', () => {
    let range = rangeOf('week', '2027-01-05', 'monday')
    const seen: string[] = []
    for (let i = 0; i < 4; i++) {
      seen.unshift(range.from)
      range = rangeOf('week', stepAnchor(range, -1), 'monday')
    }
    expect(seen).toEqual(['2026-12-14', '2026-12-21', '2026-12-28', '2027-01-04'])
    for (let i = 0; i < 3; i++) range = rangeOf('week', stepAnchor(range, 1), 'monday')
    expect(range.from).toBe('2026-12-28')
  })
})

describe('eachDay', () => {
  it('lists every date of the range in order, also when a month ends', () => {
    expect(eachDay({ from: '2026-11-29', to: '2026-12-02' })).toEqual([
      '2026-11-29',
      '2026-11-30',
      '2026-12-01',
      '2026-12-02',
    ])
    expect(eachDay({ from: '2026-12-02', to: '2026-12-01' })).toEqual([])
    expect(eachDay(rangeOf('year', '2028-05-05', 'monday'))).toHaveLength(366)
  })
})

describe('civilDateOf', () => {
  // 2026-12-31 23:30 UTC.
  const instant = Date.UTC(2026, 11, 31, 23, 30)

  it('tells the date in the zone, which is not always the date in UTC', () => {
    expect(civilDateOf(instant, 'UTC')).toBe('2026-12-31')
    expect(civilDateOf(instant, 'Pacific/Auckland')).toBe('2027-01-01') // UTC+13
    expect(civilDateOf(instant, 'America/Los_Angeles')).toBe('2026-12-31') // UTC-8
    expect(civilDateOf(instant, 'Pacific/Kiritimati')).toBe('2027-01-01') // UTC+14
    expect(civilDateOf(instant, 'Pacific/Pago_Pago')).toBe('2026-12-31') // UTC-11
    // A time at which a zone is on the other side of its midnight than the UTC date.
    expect(civilDateOf(Date.UTC(2026, 11, 31, 0, 30), 'America/New_York')).toBe('2026-12-30')
  })

  it('follows the daylight saving time of the zone', () => {
    // Europe/Berlin moves its clocks at 01:00 UTC on 2026-03-29: 00:30 UTC is 01:30, 01:30 UTC is 03:30.
    expect(civilDateOf(Date.UTC(2026, 2, 28, 22, 59), 'Europe/Berlin')).toBe('2026-03-28')
    expect(civilDateOf(Date.UTC(2026, 2, 28, 23, 0), 'Europe/Berlin')).toBe('2026-03-29')
    expect(civilDateOf(Date.UTC(2026, 9, 24, 21, 59), 'Europe/Berlin')).toBe('2026-10-24')
    expect(civilDateOf(Date.UTC(2026, 9, 24, 22, 0), 'Europe/Berlin')).toBe('2026-10-25')
  })

  it('uses the zone of the machine for an empty name, and throws for a name the engine does not know', () => {
    expect(civilDateOf(instant, '')).toMatch(/^\d{4}-\d{2}-\d{2}$/)
    expect(() => civilDateOf(instant, 'Europe/Nowhere')).toThrow(RangeError)
  })
})

describe('the text of dates', () => {
  it('writes day, month and year in this order, with the names of the locale', () => {
    expect(formatDay('2026-12-14', 'en-US')).toBe('Mon 14 Dec 2026')
    expect(formatDayShort('2026-12-14', 'en-US')).toBe('Mon 14')
    expect(formatDayMonth('2026-12-14', 'en-US')).toBe('14 Dec')
    expect(formatMonthShort('2026-12-01', false, 'en-US')).toBe('Dec')
    expect(formatMonthShort('2027-01-01', true, 'en-US')).toBe('Jan 2027')
  })

  it('writes a range as short as is clear', () => {
    expect(rangeText('2026-11-01', '2026-11-30')).toBe('1 to 30 November 2026')
    expect(rangeText('2026-11-30', '2026-12-06')).toBe('30 November to 6 December 2026')
    expect(rangeText('2026-12-28', '2027-01-03')).toBe('28 December 2026 to 3 January 2027')
    expect(rangeText('2026-01-01', '2026-12-31')).toBe('1 January to 31 December 2026')
    expect(rangeText('2026-12-14', '2026-12-14')).toBe('14 December 2026')
  })
})
