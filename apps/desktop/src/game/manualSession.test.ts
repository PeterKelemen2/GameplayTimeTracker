import { describe, expect, it } from 'vitest'
import type { OffsetAt } from './localTime'
import {
  MAX_DURATION_S,
  REPEATED_NOTE,
  checkManual,
  resolveDuration,
  resolveStart,
  type ManualInput,
} from './manualSession'

const HOUR = 3_600_000
/** UTC+1 all year, so the arithmetic in the tests is easy to follow. */
const plus1: OffsetAt = () => HOUR
// New York, 2026: forward on 03-08 at 07:00Z, back on 11-01 at 06:00Z.
const newYork: OffsetAt = (t) =>
  t < Date.UTC(2026, 2, 8, 7, 0) || t >= Date.UTC(2026, 10, 1, 6, 0) ? -5 * HOUR : -4 * HOUR

const input = (overrides: Partial<ManualInput> = {}): ManualInput => ({
  date: '2026-12-14',
  time: '21:30',
  hours: '1',
  minutes: '30',
  ...overrides,
})
const NOW = Date.UTC(2026, 11, 15, 12, 0) // 2026-12-15 13:00 in UTC+1.

describe('resolveStart', () => {
  it('turns the local date and time into an instant', () => {
    expect(resolveStart(input(), plus1)).toEqual({
      startedAt: Date.UTC(2026, 11, 14, 20, 30),
      note: null,
    })
  })

  it('names the field when the date or the time is missing or wrong', () => {
    expect(resolveStart(input({ date: '' }), plus1).problem).toEqual({
      field: 'date',
      message: 'Choose the start date.',
    })
    expect(resolveStart(input({ date: '14/12/2026' }), plus1).problem?.field).toBe('date')
    expect(resolveStart(input({ date: '2026-02-30' }), plus1).problem?.field).toBe('date')
    expect(resolveStart(input({ time: '' }), plus1).problem).toEqual({
      field: 'time',
      message: 'Choose the start time.',
    })
    expect(resolveStart(input({ time: '25:00' }), plus1).problem?.field).toBe('time')
    expect(resolveStart(input({ time: '9pm' }), plus1).problem?.field).toBe('time')
  })

  it('refuses a start before the year 2000, as the core does', () => {
    expect(resolveStart(input({ date: '1999-12-31' }), plus1).problem).toEqual({
      field: 'date',
      message: 'The session cannot start before the year 2000.',
    })
    expect(resolveStart(input({ date: '0050-01-01' }), plus1).problem?.field).toBe('date')
    expect(resolveStart(input({ date: '2000-01-01', time: '01:00' }), plus1).startedAt).toBe(
      Date.UTC(2000, 0, 1, 0, 0),
    )
  })

  it('refuses a time that does not exist because the clocks go forward', () => {
    const result = resolveStart(input({ date: '2026-03-08', time: '02:30' }), newYork)
    expect(result.problem?.field).toBe('start')
    expect(result.problem?.message).toBe(
      'This time does not exist on that date, because the clocks go forward then. Choose another time.',
    )
  })

  it('takes the first instant of a time that happens twice, and says so', () => {
    expect(resolveStart(input({ date: '2026-11-01', time: '01:30' }), newYork)).toEqual({
      startedAt: Date.UTC(2026, 10, 1, 5, 30),
      note: REPEATED_NOTE,
    })
  })

  it('has no note for the hours around a change', () => {
    expect(resolveStart(input({ date: '2026-11-01', time: '00:59' }), newYork).note).toBeNull()
    expect(resolveStart(input({ date: '2026-11-01', time: '02:00' }), newYork).note).toBeNull()
    expect(resolveStart(input({ date: '2026-03-08', time: '03:00' }), newYork).note).toBeNull()
  })

  it('does not trust the text: spaces are trimmed, other junk is refused', () => {
    expect(resolveStart(input({ date: ' 2026-12-14 ', time: ' 21:30 ' }), plus1).startedAt).toBe(
      Date.UTC(2026, 11, 14, 20, 30),
    )
    expect(resolveStart(input({ date: '2026-12-14\u0000' }), plus1).problem?.field).toBe('date')
    expect(resolveStart(input({ time: '21:30‮' }), plus1).problem?.field).toBe('time')
    expect(resolveStart(input({ date: '9'.repeat(10_000) }), plus1).problem?.field).toBe('date')
  })
})

describe('resolveDuration', () => {
  it('gives whole seconds from hours and minutes', () => {
    expect(resolveDuration({ hours: '1', minutes: '30' })).toEqual({ durationS: 5400 })
    expect(resolveDuration({ hours: '0', minutes: '1' })).toEqual({ durationS: 60 })
    expect(resolveDuration({ hours: '2', minutes: '' })).toEqual({ durationS: 7200 })
    expect(resolveDuration({ hours: '', minutes: '45' })).toEqual({ durationS: 2700 })
    expect(resolveDuration({ hours: ' 3 ', minutes: ' 5 ' })).toEqual({ durationS: 11100 })
    expect(Number.isInteger(resolveDuration({ hours: '7', minutes: '59' }).durationS)).toBe(true)
  })

  it('accepts exactly 7 days and refuses a minute more', () => {
    expect(resolveDuration({ hours: '168', minutes: '0' })).toEqual({ durationS: MAX_DURATION_S })
    expect(resolveDuration({ hours: '168', minutes: '1' }).problem).toEqual({
      field: 'duration',
      message: 'A session can last 168 hours (7 days) at most.',
    })
  })

  it('refuses nothing and zero', () => {
    for (const blank of [
      { hours: '', minutes: '' },
      { hours: '0', minutes: '0' },
    ]) {
      expect(resolveDuration(blank).problem).toEqual({
        field: 'duration',
        message: 'Enter how long the session lasted: at least 1 minute.',
      })
    }
  })

  it.each([
    ['hours', { hours: '-1', minutes: '0' }],
    ['hours', { hours: '1.5', minutes: '0' }],
    ['hours', { hours: 'abc', minutes: '0' }],
    ['hours', { hours: '1e2', minutes: '0' }],
    ['hours', { hours: '169', minutes: '0' }],
    ['hours', { hours: '999999999999999999999999', minutes: '0' }],
    ['hours', { hours: '１', minutes: '0' }], // A full-width digit.
    ['minutes', { hours: '1', minutes: '60' }],
    ['minutes', { hours: '1', minutes: '-5' }],
    ['minutes', { hours: '1', minutes: '0.5' }],
    ['minutes', { hours: '1', minutes: 'NaN' }],
    ['minutes', { hours: '1', minutes: 'Infinity' }],
  ])('names the %s field for %j', (field, typed) => {
    expect(resolveDuration(typed).problem?.field).toBe(field)
  })
})

describe('checkManual', () => {
  it('gives the values to send when everything is right', () => {
    expect(checkManual(input(), NOW, plus1)).toEqual({
      start: null,
      duration: null,
      value: { startedAt: Date.UTC(2026, 11, 14, 20, 30), durationS: 5400 },
    })
  })

  it('allows a session that ends exactly now, and refuses one that ends a minute later', () => {
    // 2026-12-15 12:30 in UTC+1 is 11:30Z. One hour long ends at 12:30Z.
    const endsNow = input({ date: '2026-12-15', time: '12:00', hours: '1', minutes: '0' })
    expect(checkManual(endsNow, Date.UTC(2026, 11, 15, 12, 0), plus1).value).not.toBeNull()
    const result = checkManual(endsNow, Date.UTC(2026, 11, 15, 11, 59), plus1)
    expect(result.value).toBeNull()
    expect(result.start).toEqual({
      field: 'start',
      message:
        'The session cannot end in the future. Choose an earlier start or a shorter session.',
    })
    expect(result.duration).toBeNull()
  })

  it('refuses a start in the future', () => {
    const result = checkManual(input({ date: '2027-01-01' }), NOW, plus1)
    expect(result.start?.field).toBe('start')
    expect(result.value).toBeNull()
  })

  it('reports the start and the length together, so the user sees every problem at once', () => {
    const result = checkManual(input({ date: '', hours: 'x' }), NOW, plus1)
    expect(result.start?.field).toBe('date')
    expect(result.duration?.field).toBe('hours')
    expect(result.value).toBeNull()
  })

  it('refuses a time that does not exist, with the length fine', () => {
    const result = checkManual(input({ date: '2026-03-08', time: '02:15' }), NOW, newYork)
    expect(result.start?.field).toBe('start')
    expect(result.duration).toBeNull()
    expect(result.value).toBeNull()
  })

  it('sends the first instant for a repeated time, whichever of the two the user meant', () => {
    const result = checkManual(input({ date: '2026-11-01', time: '01:30' }), NOW, newYork)
    expect(result.value?.startedAt).toBe(Date.UTC(2026, 10, 1, 5, 30))
  })

  it('compares the end with now in real time, so a long session over a change still ends where it should', () => {
    // 2026-11-01 00:30 EDT (04:30Z) plus 3 hours is 07:30Z, which is 02:30 EST: three real hours, not two.
    const result = checkManual(
      input({ date: '2026-11-01', time: '00:30', hours: '3', minutes: '0' }),
      Date.UTC(2026, 10, 1, 7, 30),
      newYork,
    )
    expect(result.value).toEqual({ startedAt: Date.UTC(2026, 10, 1, 4, 30), durationS: 10_800 })
    const early = checkManual(
      input({ date: '2026-11-01', time: '00:30', hours: '3', minutes: '0' }),
      Date.UTC(2026, 10, 1, 7, 29),
      newYork,
    )
    expect(early.value).toBeNull()
  })
})
