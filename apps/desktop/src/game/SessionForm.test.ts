import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import { alerts, button, field, text } from '../test/dom'
import { commands, emit, fail, ok, resetCore } from '../test/core'
import { detail, endedSession, runningSession } from '../test/fixtures'
import { deferred } from '../test/deferred'
import { useTimeZone } from '../test/timezone'
import { localDateTimeFormatter } from './localTime'

vi.mock('../bindings', () => import('../test/core'))

// 2026-12-15 12:00 in New York (EST, UTC-5).
const NOW = Date.UTC(2026, 11, 15, 17, 0)
/** The page's own formatter, made when it is used: the time zone of a test is set before each test. */
const format = (epochMs: number): string => localDateTimeFormatter()(epochMs)

let app: Awaited<ReturnType<typeof mountApp>>
const input = (label: string) => field(label).element as HTMLInputElement
const focused = () => document.activeElement
const invalid = (label: string) => input(label).getAttribute('aria-invalid')
const describedBy = (label: string): string => {
  const id = input(label).getAttribute('aria-describedby')
  return id === null ? '' : (document.getElementById(id)?.textContent ?? '').trim()
}

async function setup(): Promise<void> {
  vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval', 'Date'] })
  vi.setSystemTime(NOW)
  resetCore()
  commands.gamesGet.mockResolvedValue(ok(detail()))
  app = await mountApp('/games/g1')
}
afterEach(() => {
  app?.wrapper.unmount()
  resetStores()
  vi.useRealTimers()
})

/** Types into the form. A missing key keeps the field as it is. */
async function fill(values: Partial<Record<'date' | 'time' | 'hours' | 'minutes', string>>) {
  const labels = { date: 'Start date', time: 'Start time', hours: 'Hours', minutes: 'Minutes' }
  for (const [key, value] of Object.entries(values)) {
    await field(labels[key as keyof typeof labels]).setValue(value)
  }
}
const submit = async () => {
  await button('Add session').trigger('click')
  await flushPromises()
}
const sessionAdded = () => ok(endedSession({ id: 'new', source: 'manual' }))

describe('adding a session', () => {
  useTimeZone('America/New_York')
  beforeEach(() => setup())

  it('has a label for every input and a named submit button', () => {
    for (const label of ['Start date', 'Start time', 'Hours', 'Minutes']) {
      expect(input(label).tagName).toBe('INPUT')
    }
    expect(input('Start date').type).toBe('date')
    expect(input('Start time').type).toBe('time')
    expect(input('Start time').step).toBe('60')
    expect(input('Hours').type).toBe('number')
    expect(input('Minutes').type).toBe('number')
    expect(button('Add session').attributes('type')).toBe('submit')
    // The two parts are named groups.
    const groups = [...document.querySelectorAll('[role="group"][aria-labelledby]')]
    const names = groups.map(
      (g) => document.getElementById(g.getAttribute('aria-labelledby')!)?.textContent,
    )
    expect(names).toEqual(['When it started (your local time)', 'How long it lasted'])
  })

  it('starts with today in the date field, and limits the date field to 2000 until today', () => {
    expect(input('Start date').value).toBe('2026-12-15')
    expect(input('Start date').max).toBe('2026-12-15')
    expect(input('Start date').min).toBe('2000-01-01')
    expect(input('Start time').value).toBe('')
  })

  it('sends the local start as an instant and the length in whole seconds', async () => {
    commands.sessionsAddManual.mockResolvedValue(sessionAdded())
    await fill({ date: '2026-12-14', time: '21:30', hours: '1', minutes: '30' })
    await submit()
    // 21:30 EST is 02:30Z the next day.
    expect(commands.sessionsAddManual).toHaveBeenCalledTimes(1)
    expect(commands.sessionsAddManual).toHaveBeenCalledWith(
      'g1',
      Date.UTC(2026, 11, 15, 2, 30),
      5400,
    )
    expect(alerts()).toEqual([])
  })

  it('says that the session was added, loads the list again and gets ready for the next one', async () => {
    commands.sessionsAddManual.mockResolvedValue(sessionAdded())
    commands.sessionsList.mockClear()
    const added = endedSession({
      id: 'new',
      source: 'manual',
      started_at: Date.UTC(2026, 11, 15, 2, 30),
      ended_at: Date.UTC(2026, 11, 15, 4, 0),
    })
    commands.sessionsList.mockResolvedValue(ok([added]))
    await fill({ date: '2026-12-14', time: '21:30', hours: '1', minutes: '30' })
    await submit()

    expect(commands.sessionsList).toHaveBeenCalledWith('g1', null)
    expect(document.querySelector('li[data-session-id="new"]')?.textContent).toContain('Manual')
    expect(document.querySelector('[role="status"]')?.textContent).toContain(
      `Session added: 1 h 30 m from ${format(added.started_at)}.`,
    )
    expect(input('Start date').value).toBe('2026-12-14') // Sessions of one evening share the date.
    expect(input('Start time').value).toBe('')
    expect(input('Hours').value).toBe('')
    expect(input('Minutes').value).toBe('')
  })

  it('clears the success message when the next session is sent', async () => {
    commands.sessionsAddManual.mockResolvedValue(sessionAdded())
    await fill({ date: '2026-12-14', time: '21:30', hours: '1', minutes: '30' })
    await submit()
    expect(document.querySelector('[role="status"]')?.textContent).toContain('Session added')
    await submit() // The form is empty now, so the page refuses.
    expect(document.querySelector('[role="status"]')?.textContent?.trim()).toBe('')
  })

  it('accepts hours only, or minutes only', async () => {
    commands.sessionsAddManual.mockResolvedValue(sessionAdded())
    await fill({ time: '10:00', hours: '2', minutes: '' })
    await submit()
    expect(commands.sessionsAddManual).toHaveBeenLastCalledWith(
      'g1',
      Date.UTC(2026, 11, 15, 15, 0),
      7200,
    )
    await fill({ time: '10:00', hours: '', minutes: '45' })
    await submit()
    expect(commands.sessionsAddManual).toHaveBeenLastCalledWith(
      'g1',
      Date.UTC(2026, 11, 15, 15, 0),
      2700,
    )
  })

  it('allows the longest session, 7 days, that ended before now', async () => {
    commands.sessionsAddManual.mockResolvedValue(sessionAdded())
    await fill({ date: '2026-12-01', time: '00:00', hours: '168', minutes: '0' })
    await submit()
    expect(commands.sessionsAddManual).toHaveBeenCalledWith(
      'g1',
      Date.UTC(2026, 11, 1, 5, 0),
      604_800,
    )
  })

  it('does not send a second request while the first one runs', async () => {
    const pending = deferred()
    commands.sessionsAddManual.mockReturnValue(pending.promise)
    await fill({ time: '10:00', hours: '1' })
    await button('Add session').trigger('click')
    expect(button('Add session').attributes('disabled')).toBeDefined()
    await button('Add session').trigger('click')
    expect(commands.sessionsAddManual).toHaveBeenCalledTimes(1)
    pending.resolve(sessionAdded())
    await flushPromises()
    expect(button('Add session').attributes('disabled')).toBeUndefined()
  })
})

describe('what the page checks before it asks the core', () => {
  useTimeZone('America/New_York')
  beforeEach(() => setup())

  it('names each empty field and sends nothing', async () => {
    await fill({ date: '' })
    await submit()
    expect(commands.sessionsAddManual).not.toHaveBeenCalled()
    expect(alerts()).toEqual([
      'Choose the start date.',
      'Enter how long the session lasted: at least 1 minute.',
    ])
    expect(invalid('Start date')).toBe('true')
    expect(invalid('Start time')).toBe('false')
    expect(invalid('Hours')).toBe('true')
    expect(invalid('Minutes')).toBe('true')
  })

  it('points each input at its message and moves the focus to the first wrong input', async () => {
    await submit()
    // The date is today, so the time is the first that is missing.
    expect(alerts()[0]).toBe('Choose the start time.')
    expect(describedBy('Start time')).toBe('Choose the start time.')
    expect(describedBy('Start date')).toBe('Choose the start time.')
    expect(describedBy('Hours')).toBe('Enter how long the session lasted: at least 1 minute.')
    expect(focused()).toBe(input('Start time'))
  })

  it('refuses a length that is not a whole number of hours and minutes', async () => {
    await fill({ time: '10:00', hours: '1.5', minutes: '0' })
    await submit()
    expect(alerts()).toEqual(['Hours must be a whole number from 0 to 168.'])
    expect(invalid('Hours')).toBe('true')
    expect(invalid('Minutes')).toBe('false')
    expect(focused()).toBe(input('Hours'))

    await fill({ hours: '1', minutes: '60' })
    await submit()
    expect(alerts()).toEqual(['Minutes must be a whole number from 0 to 59.'])
    expect(focused()).toBe(input('Minutes'))
    expect(commands.sessionsAddManual).not.toHaveBeenCalled()
  })

  it('refuses more than 7 days', async () => {
    await fill({ date: '2026-12-01', time: '10:00', hours: '168', minutes: '1' })
    await submit()
    expect(alerts()).toEqual(['A session can last 168 hours (7 days) at most.'])
    expect(invalid('Hours')).toBe('true')
    expect(invalid('Minutes')).toBe('true')
  })

  it('refuses a session that would end in the future', async () => {
    // It is 12:00 now. 11:30 plus one hour ends at 12:30.
    await fill({ date: '2026-12-15', time: '11:30', hours: '1', minutes: '0' })
    await submit()
    expect(alerts()).toEqual([
      'The session cannot end in the future. Choose an earlier start or a shorter session.',
    ])
    expect(invalid('Start date')).toBe('true')
    expect(invalid('Start time')).toBe('true')
    expect(commands.sessionsAddManual).not.toHaveBeenCalled()
    // An hour earlier is fine.
    commands.sessionsAddManual.mockResolvedValue(sessionAdded())
    await fill({ time: '11:00' })
    await submit()
    expect(commands.sessionsAddManual).toHaveBeenCalledWith(
      'g1',
      Date.UTC(2026, 11, 15, 16, 0),
      3600,
    )
    expect(alerts()).toEqual([])
  })

  it('refuses a start before 2000', async () => {
    // A date field with a `min` still holds the text, and a webview that shows a plain text field takes any text.
    await fill({ date: '1999-12-31', time: '10:00', hours: '1' })
    expect(input('Start date').value).toBe('1999-12-31')
    await submit()
    expect(alerts()).toEqual(['The session cannot start before the year 2000.'])
    expect(invalid('Start date')).toBe('true')
    expect(commands.sessionsAddManual).not.toHaveBeenCalled()
  })

  it('clears the old messages on the next try', async () => {
    await submit()
    expect(alerts().length).toBeGreaterThan(0)
    commands.sessionsAddManual.mockResolvedValue(sessionAdded())
    await fill({ time: '10:00', hours: '1' })
    await submit()
    expect(alerts()).toEqual([])
    expect(invalid('Start time')).toBe('false')
  })
})

describe('daylight saving time, New York', () => {
  useTimeZone('America/New_York')
  beforeEach(() => setup())

  it('refuses a time that the clocks skip, names the reason and sends nothing', async () => {
    await fill({ date: '2026-03-08', time: '02:30', hours: '1', minutes: '0' })
    await submit()
    expect(alerts()).toEqual([
      'This time does not exist on that date, because the clocks go forward then. Choose another time.',
    ])
    expect(invalid('Start date')).toBe('true')
    expect(invalid('Start time')).toBe('true')
    expect(commands.sessionsAddManual).not.toHaveBeenCalled()
    expect(focused()).toBe(input('Start date'))
  })

  it('accepts the minute before and the minute after the skipped hour', async () => {
    commands.sessionsAddManual.mockResolvedValue(sessionAdded())
    await fill({ date: '2026-03-08', time: '01:59', hours: '0', minutes: '1' })
    await submit()
    expect(commands.sessionsAddManual).toHaveBeenLastCalledWith(
      'g1',
      Date.UTC(2026, 2, 8, 6, 59),
      60,
    )
    await fill({ time: '03:00', hours: '0', minutes: '1' }) // A success clears the time and the length.
    await submit()
    expect(commands.sessionsAddManual).toHaveBeenLastCalledWith(
      'g1',
      Date.UTC(2026, 2, 8, 7, 0),
      60,
    )
  })

  it('takes the first instant of a time that happens twice, and says so while the user types', async () => {
    commands.sessionsAddManual.mockResolvedValue(sessionAdded())
    await fill({ date: '2026-11-01', time: '01:30', hours: '0', minutes: '20' })
    expect(text()).toContain(
      'This time happens twice that day, because the clocks go back. GTT uses the first one.',
    )
    expect(describedBy('Start time')).toBe('')
    await submit()
    // 01:30 EDT, the first one, is 05:30Z. The second, 01:30 EST, would be 06:30Z.
    expect(commands.sessionsAddManual).toHaveBeenCalledWith(
      'g1',
      Date.UTC(2026, 10, 1, 5, 30),
      1200,
    )
    expect(alerts()).toEqual([])
  })

  it('shows no note for a time that happens once', async () => {
    await fill({ date: '2026-11-01', time: '02:30' })
    expect(text()).not.toContain('happens twice')
    await fill({ date: '2026-11-02', time: '01:30' })
    expect(text()).not.toContain('happens twice')
  })

  it('sends a session that crosses the change as real seconds', async () => {
    // 00:30 EDT to 02:30 EST is 3 real hours.
    commands.sessionsAddManual.mockResolvedValue(sessionAdded())
    await fill({ date: '2026-11-01', time: '00:30', hours: '3', minutes: '0' })
    await submit()
    expect(commands.sessionsAddManual).toHaveBeenCalledWith(
      'g1',
      Date.UTC(2026, 10, 1, 4, 30),
      10_800,
    )
  })
})

describe('daylight saving time, Berlin', () => {
  useTimeZone('Europe/Berlin')
  beforeEach(() => setup())

  it('refuses 02:30 on the day the clocks go forward, and takes the first 02:30 on the day they go back', async () => {
    commands.sessionsAddManual.mockResolvedValue(sessionAdded())
    await fill({ date: '2026-03-29', time: '02:30', hours: '1', minutes: '0' })
    await submit()
    expect(alerts()).toHaveLength(1)
    expect(commands.sessionsAddManual).not.toHaveBeenCalled()

    await fill({ date: '2026-10-25', time: '02:30', hours: '1', minutes: '0' })
    await submit()
    // 02:30 CEST (UTC+2), the first one, is 00:30Z.
    expect(commands.sessionsAddManual).toHaveBeenCalledWith(
      'g1',
      Date.UTC(2026, 9, 25, 0, 30),
      3600,
    )
  })
})

const overlap = (started: number, ended: number | null, source = 'tracked') =>
  fail(
    'session.overlap',
    'The time overlaps a tracked session of this game. Choose another time, or delete that session',
    {
      session_id: 'x',
      started_at: started,
      ended_at: ended,
      source,
    },
  )

describe('what the core answers', () => {
  useTimeZone('America/New_York')
  beforeEach(async () => {
    await setup()
    await fill({ date: '2026-12-14', time: '21:30', hours: '1', minutes: '30' })
  })

  it('names the session in the way by its local times', async () => {
    const started = Date.UTC(2026, 11, 15, 2, 0)
    const ended = Date.UTC(2026, 11, 15, 3, 15)
    commands.sessionsAddManual.mockResolvedValue(overlap(started, ended))
    await submit()
    expect(alerts()).toEqual([
      `This time overlaps a tracked session of this game, from ${format(started)} to ${format(ended)}. Delete that session or choose another time.`,
    ])
    // The times are the user's: 21:00 to 22:15 in New York.
    expect(alerts()[0]).toMatch(/9:00|21:00/)
    expect(alerts()[0]).toMatch(/10:15|22:15/)
    expect(input('Start date').value).toBe('2026-12-14') // What the user typed stays.
    expect(input('Hours').value).toBe('1')
  })

  it('says "still running" when the session in the way has no end', async () => {
    const started = Date.UTC(2026, 11, 15, 2, 0)
    commands.sessionsAddManual.mockResolvedValue(overlap(started, null))
    await submit()
    expect(alerts()).toEqual([
      `This time overlaps a tracked session of this game, that started at ${format(started)} and is still running. Delete that session or choose another time.`,
    ])
  })

  it.each(['tracked', 'manual', 'imported'])('names a %s session as such', async (source) => {
    commands.sessionsAddManual.mockResolvedValue(
      overlap(Date.UTC(2026, 11, 15, 2, 0), null, source),
    )
    await submit()
    expect(alerts()[0]).toContain(`overlaps a ${source} session`)
  })

  it('does not fail on an unknown source, and does not name it', async () => {
    commands.sessionsAddManual.mockResolvedValue(
      overlap(Date.UTC(2026, 11, 15, 2, 0), null, '<b>x</b>'),
    )
    await submit()
    expect(alerts()[0]).toContain('overlaps a session of this game')
    expect(document.querySelector('[role="alert"] b')).toBeNull()
  })

  it('falls back to the core message when the details are not what the core sends', async () => {
    for (const details of [
      undefined,
      null,
      'x',
      [],
      {},
      { started_at: 'soon' },
      { started_at: 1, ended_at: 'x' },
    ]) {
      commands.sessionsAddManual.mockResolvedValue(
        fail('session.overlap', 'The time overlaps a tracked session of this game.', details),
      )
      await submit()
      expect(alerts()).toEqual([
        'The session could not be added. The time overlaps a tracked session of this game.',
      ])
    }
  })

  it('shows an overlap with a session that the list shows too', async () => {
    const running = runningSession({ id: 'r', started_at: Date.UTC(2026, 11, 15, 2, 0) })
    commands.sessionsList.mockResolvedValue(ok([running]))
    commands.sessionsAddManual.mockResolvedValue(overlap(running.started_at, null))
    emit('core-resync')
    await submit()
    expect(text()).toContain(format(running.started_at))
    expect(alerts()[0]).toContain('is still running')
  })

  it('puts a started_at error at the start, with the core message', async () => {
    commands.sessionsAddManual.mockResolvedValue(
      fail('validation.invalid', 'The session cannot end in the future', { field: 'started_at' }),
    )
    await submit()
    expect(alerts()).toEqual(['The session cannot end in the future'])
    expect(invalid('Start date')).toBe('true')
    expect(invalid('Start time')).toBe('true')
    expect(invalid('Hours')).toBe('false')
    expect(describedBy('Start date')).toBe('The session cannot end in the future')
    expect(focused()).toBe(input('Start date'))
  })

  it('puts a duration_s error at the length, with the core message', async () => {
    commands.sessionsAddManual.mockResolvedValue(
      fail('validation.invalid', 'The duration must be from 1 second to 7 days', {
        field: 'duration_s',
      }),
    )
    await submit()
    expect(alerts()).toEqual(['The duration must be from 1 second to 7 days'])
    expect(invalid('Hours')).toBe('true')
    expect(invalid('Minutes')).toBe('true')
    expect(invalid('Start date')).toBe('false')
    expect(describedBy('Minutes')).toBe('The duration must be from 1 second to 7 days')
    expect(focused()).toBe(input('Hours'))
  })

  it('shows a validation error of another field as a message of the form', async () => {
    commands.sessionsAddManual.mockResolvedValue(
      fail('validation.invalid', 'Something else is wrong', { field: 'visibility' }),
    )
    await submit()
    expect(alerts()).toEqual(['Something else is wrong'])
    expect(document.querySelectorAll('[aria-invalid="true"]')).toHaveLength(0)
  })

  it('says that the game is gone for game.not_found', async () => {
    commands.sessionsAddManual.mockResolvedValue(fail('game.not_found', 'Game not found'))
    await submit()
    expect(alerts()).toEqual(['This game no longer exists. It may have been deleted.'])
  })

  it('shows another failure with a lead-in, and never the success message', async () => {
    commands.sessionsAddManual.mockResolvedValue(fail('internal.database', 'Database error'))
    await submit()
    expect(alerts()).toEqual(['The session could not be added. Database error'])
    expect(document.querySelector('[role="status"]')?.textContent?.trim()).toBe('')
  })

  it('shows a failure of the bridge itself', async () => {
    commands.sessionsAddManual.mockRejectedValue(new Error('the bridge is down'))
    await submit()
    expect(alerts()).toEqual(['The session could not be added. the bridge is down'])
  })

  it('keeps the form as it was after an error, ready for another try', async () => {
    commands.sessionsAddManual.mockResolvedValueOnce(overlap(Date.UTC(2026, 11, 15, 2, 0), null))
    await submit()
    commands.sessionsAddManual.mockResolvedValueOnce(sessionAdded())
    await fill({ time: '18:00' })
    await submit()
    expect(commands.sessionsAddManual).toHaveBeenLastCalledWith(
      'g1',
      Date.UTC(2026, 11, 14, 23, 0),
      5400,
    )
    expect(alerts()).toEqual([])
  })
})
