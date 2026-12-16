import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { nextTick } from 'vue'
import { formatDuration } from '../format'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import { commands, emit, fail, ok, resetCore } from '../test/core'
import { alerts, button, field, hasButton, link, text } from '../test/dom'
import { game, runningSession } from '../test/fixtures'
import { dailyStats, HOUR, quietStats, totals } from '../test/stats'
import { formatDay, formatRange } from './dates'
import { REFRESH_MS } from './useStats'

vi.mock('../bindings', () => import('../test/core'))
// The zone that the page sends. The tests set it; the real one is whatever the machine has.
const zone = vi.hoisted(() => ({ name: 'UTC' }))
vi.mock('./timeZone', () => ({ localTimeZone: () => zone.name }))

/** A Thursday, 12:00 UTC. The week of Monday 28 December runs into 2027, and December is the last month. */
const NOW = new Date('2026-12-31T12:00:00Z')

let app: Awaited<ReturnType<typeof mountApp>> | undefined

beforeEach(() => {
  resetCore()
  quietStats()
  zone.name = 'UTC'
  vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval', 'Date'] })
  vi.setSystemTime(NOW)
})
afterEach(() => {
  app?.wrapper.unmount()
  app = undefined
  resetStores()
  vi.useRealTimers()
})

const open = async (path = '/stats') => (app = await mountApp(path))
const asked = () => commands.statsDaily.mock.calls.map((call) => call.slice(0, 4))
const lastAsked = () => asked()[asked().length - 1]
const select = () => field('Game').element as HTMLSelectElement

/** The rows of the totals table, as the texts of their cells. */
const totalsRows = () =>
  [...document.querySelectorAll('section[aria-labelledby="stats-totals"] tbody tr')].map((tr) =>
    [...tr.children].map((cell) => cell.textContent?.trim()),
  )

function deferred<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((r) => (resolve = r))
  return { promise, resolve }
}

describe('reaching the page', () => {
  it('opens from the library, and has a way back', async () => {
    await open('/')
    await link('Stats').trigger('click')
    await flushPromises()
    expect(app!.router.route.name).toBe('stats')
    expect(document.querySelector('h1')?.textContent).toBe('Stats')

    await link('Library').trigger('click')
    await flushPromises()
    expect(app!.router.route.name).toBe('library')
  })

  it('asks the core for the totals and for this week, once', async () => {
    await open()
    expect(commands.statsTotals).toHaveBeenCalledTimes(1)
    expect(commands.statsDaily).toHaveBeenCalledTimes(1)
  })
})

describe('loading and errors', () => {
  it('says that it is loading until the core answers', async () => {
    const daily = deferred<unknown>()
    const totalsAnswer = deferred<unknown>()
    commands.statsDaily.mockReturnValue(daily.promise)
    commands.statsTotals.mockReturnValue(totalsAnswer.promise)
    await open()
    expect(text()).toContain('Loading the chart…')
    expect(text()).toContain('Loading the totals…')
    expect(document.querySelector('figure')).toBeNull()
    expect(alerts()).toEqual([])

    daily.resolve(ok(dailyStats('2026-12-28', '2027-01-03')))
    totalsAnswer.resolve(ok(totals()))
    await flushPromises()
    expect(text()).not.toContain('Loading')
    expect(document.querySelector('figure')).not.toBeNull()
  })

  it('shows the text of the core when it refuses the range or the zone', async () => {
    commands.statsDaily.mockResolvedValue(
      fail('validation.invalid', 'time_zone is not a time zone of the database', {
        field: 'time_zone',
      }),
    )
    await open()
    expect(alerts()).toEqual(['time_zone is not a time zone of the database Try again'])
    expect(document.querySelector('figure')).toBeNull()
    expect(text()).not.toContain('Loading the chart')
  })

  it('shows another error with what failed, and tries again on request', async () => {
    commands.statsDaily.mockResolvedValue(fail('internal.database', 'Database error'))
    await open()
    expect(alerts()[0]).toContain('The daily chart could not be loaded. Database error')

    commands.statsDaily.mockImplementation(async (...args: unknown[]) =>
      ok(dailyStats(args[0] as string, args[1] as string)),
    )
    await button('Try again').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual([])
    expect(document.querySelector('figure')).not.toBeNull()
  })

  it('does not hide the totals when only the chart fails, nor the chart when only the totals fail', async () => {
    commands.statsDaily.mockResolvedValue(fail('internal.database', 'Database error'))
    commands.gamesList.mockResolvedValue(ok([game({ id: 'g1', name: 'Hades' })]))
    commands.statsTotals.mockResolvedValue(ok(totals([{ game_id: 'g1', session_seconds: 600 }])))
    await open()
    expect(text()).toContain('Hades')
    expect(alerts()).toHaveLength(1)

    app!.wrapper.unmount()
    resetStores()
    commands.statsDaily.mockImplementation(async (...args: unknown[]) =>
      ok(dailyStats(args[0] as string, args[1] as string)),
    )
    commands.statsTotals.mockResolvedValue(fail('internal.database', 'Database error'))
    await open()
    expect(alerts()[0]).toContain('The totals could not be loaded. Database error')
    expect(document.querySelector('figure')).not.toBeNull()
    commands.statsTotals.mockResolvedValue(ok(totals()))
    await button('Try again').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual([])
  })

  it('keeps the chart when a refresh of the same range fails, and drops it for another range', async () => {
    commands.statsDaily.mockResolvedValue(
      ok(dailyStats('2026-12-28', '2027-01-03', { '2026-12-30': HOUR })),
    )
    await open()
    expect(document.querySelectorAll('.bar')).toHaveLength(1)

    commands.statsDaily.mockResolvedValue(fail('internal.database', 'Database error'))
    emit('games-changed', { game_ids: [] })
    await flushPromises()
    expect(alerts()[0]).toContain('Database error')
    expect(document.querySelectorAll('.bar')).toHaveLength(1)

    await button('Month').trigger('click')
    await flushPromises()
    expect(alerts()[0]).toContain('Database error')
    expect(document.querySelector('figure')).toBeNull()
  })

  it('shows an empty answer without failing', async () => {
    commands.statsDaily.mockResolvedValue(ok({ as_of: Date.now(), days: [] }))
    await open()
    expect(alerts()).toEqual([])
    expect(document.querySelector('figcaption')?.textContent).toBe('Playtime per day, no days: 0 m')
  })
})

describe('the range', () => {
  it('starts with this week, cut at the first day of the week, over a year boundary', async () => {
    await open()
    expect(lastAsked()).toEqual(['2026-12-28', '2027-01-03', 'UTC', null])
    expect(button('Week').attributes('aria-pressed')).toBe('true')
    expect(button('Month').attributes('aria-pressed')).toBe('false')
    expect(button('Year').attributes('aria-pressed')).toBe('false')
    expect(text()).toContain(formatRange({ from: '2026-12-28', to: '2027-01-03' }))
  })

  it.each([
    ['monday', '2026-12-28', '2027-01-03'],
    ['sunday', '2026-12-27', '2027-01-02'],
    ['saturday', '2026-12-26', '2027-01-01'],
    ['friday', '2026-12-28', '2027-01-03'], // Not a value of the core: Monday shows.
    [7, '2026-12-28', '2027-01-03'],
  ])('with the week start %s, this week is %s to %s', async (weekStart, from, to) => {
    commands.settingsGetAll.mockResolvedValue(ok({ 'stats.week_start': weekStart }))
    await open()
    expect(lastAsked()).toEqual([from, to, 'UTC', null])
  })

  it('moves the week when the setting changes', async () => {
    await open()
    commands.settingsGetAll.mockResolvedValue(ok({ 'stats.week_start': 'sunday' }))
    emit('settings-changed', { keys: ['stats.week_start'] })
    await flushPromises()
    expect(lastAsked()).toEqual(['2026-12-27', '2027-01-02', 'UTC', null])
  })

  it('steps back and forward over the end of a year, a week at a time', async () => {
    vi.setSystemTime(new Date('2027-01-05T12:00:00Z')) // A Tuesday.
    await open()
    expect(lastAsked()).toEqual(['2027-01-04', '2027-01-10', 'UTC', null])

    await button('Previous week').trigger('click')
    await flushPromises()
    expect(lastAsked()).toEqual(['2026-12-28', '2027-01-03', 'UTC', null])
    await button('Previous week').trigger('click')
    await flushPromises()
    expect(lastAsked()).toEqual(['2026-12-21', '2026-12-27', 'UTC', null])
    await button('Next week').trigger('click')
    await flushPromises()
    expect(lastAsked()).toEqual(['2026-12-28', '2027-01-03', 'UTC', null])
    await button('Next week').trigger('click')
    await flushPromises()
    expect(lastAsked()).toEqual(['2027-01-04', '2027-01-10', 'UTC', null])
  })

  it('steps through months and years, and a month that follows a boundary', async () => {
    await open()
    await button('Month').trigger('click')
    await flushPromises()
    expect(lastAsked()).toEqual(['2026-12-01', '2026-12-31', 'UTC', null])
    expect(button('Month').attributes('aria-pressed')).toBe('true')

    await button('Previous month').trigger('click')
    await flushPromises()
    expect(lastAsked()).toEqual(['2026-11-01', '2026-11-30', 'UTC', null])
    await button('Previous month').trigger('click')
    await flushPromises()
    expect(lastAsked()).toEqual(['2026-10-01', '2026-10-31', 'UTC', null])

    // The kind changes, the place in time stays: the year that holds October 2026.
    await button('Year').trigger('click')
    await flushPromises()
    expect(lastAsked()).toEqual(['2026-01-01', '2026-12-31', 'UTC', null])
    await button('Previous year').trigger('click')
    await flushPromises()
    expect(lastAsked()).toEqual(['2025-01-01', '2025-12-31', 'UTC', null])
    await button('Next year').trigger('click')
    await flushPromises()
    expect(lastAsked()).toEqual(['2026-01-01', '2026-12-31', 'UTC', null])
  })

  it('goes from January back to December of the year before, and from December on to January', async () => {
    vi.setSystemTime(new Date('2027-02-10T12:00:00Z'))
    await open()
    await button('Month').trigger('click')
    await button('Previous month').trigger('click')
    await flushPromises()
    expect(lastAsked()).toEqual(['2027-01-01', '2027-01-31', 'UTC', null])
    await button('Previous month').trigger('click')
    await flushPromises()
    expect(lastAsked()).toEqual(['2026-12-01', '2026-12-31', 'UTC', null])
    await button('Next month').trigger('click')
    await flushPromises()
    expect(lastAsked()).toEqual(['2027-01-01', '2027-01-31', 'UTC', null])
  })

  it('asks for the 29 days of February in a leap year, and for a year of 366 days', async () => {
    vi.setSystemTime(new Date('2028-03-05T12:00:00Z'))
    await open()
    await button('Month').trigger('click')
    await button('Previous month').trigger('click')
    await flushPromises()
    expect(lastAsked()).toEqual(['2028-02-01', '2028-02-29', 'UTC', null])

    await button('Year').trigger('click')
    await flushPromises()
    expect(lastAsked()).toEqual(['2028-01-01', '2028-12-31', 'UTC', null])
    // The chart and the table have a bar and a row for each of the 366 days.
    expect(document.querySelectorAll('.hit')).toHaveLength(366)
    expect(document.querySelectorAll('tbody tr')).toHaveLength(366)
    expect(document.querySelectorAll('svg title')).toHaveLength(366)
  })

  it('does not go past the range that holds today', async () => {
    await open()
    expect(button('Next week').element.disabled).toBe(true)
    expect(button('Today').element.disabled).toBe(true)
    await button('Previous week').trigger('click')
    await flushPromises()
    expect(button('Next week').element.disabled).toBe(false)
    expect(button('Today').element.disabled).toBe(false)

    await button('Today').trigger('click')
    await flushPromises()
    expect(lastAsked()).toEqual(['2026-12-28', '2027-01-03', 'UTC', null])
    expect(button('Next week').element.disabled).toBe(true)
  })

  it('takes this week from the date in the time zone of the webview, and sends the zone', async () => {
    // Sunday 27 December 12:00 UTC: in UTC the week of Monday 21 December, but it is already Monday in Auckland.
    vi.setSystemTime(new Date('2026-12-27T12:00:00Z'))
    await open()
    expect(lastAsked()).toEqual(['2026-12-21', '2026-12-27', 'UTC', null])

    app!.wrapper.unmount()
    resetStores()
    zone.name = 'Pacific/Auckland'
    await open()
    expect(lastAsked()).toEqual(['2026-12-28', '2027-01-03', 'Pacific/Auckland', null])

    app!.wrapper.unmount()
    resetStores()
    zone.name = 'America/Los_Angeles'
    await open()
    expect(lastAsked()).toEqual(['2026-12-21', '2026-12-27', 'America/Los_Angeles', null])
  })

  it('follows the clock past midnight while the page stays open on the current week', async () => {
    vi.setSystemTime(new Date('2027-01-03T23:50:00Z')) // Sunday night.
    await open()
    expect(lastAsked()).toEqual(['2026-12-28', '2027-01-03', 'UTC', null])
    vi.setSystemTime(new Date('2027-01-04T00:10:00Z'))
    vi.advanceTimersByTime(60_000) // The clock of the page ticks once a minute.
    await flushPromises()
    expect(lastAsked()).toEqual(['2027-01-04', '2027-01-10', 'UTC', null])
  })
})

describe('the game filter', () => {
  const library = [
    game({ id: 'g2', name: 'Hades' }),
    game({ id: 'g1', name: 'Celeste' }),
    game({ id: 'g3', name: '<img src=x onerror=alert(1)>' }),
  ]

  it('lists all games first, then each game by name', async () => {
    commands.gamesList.mockResolvedValue(ok(library))
    await open()
    expect([...select().options].map((o) => o.textContent?.trim())).toEqual([
      'All games',
      '<img src=x onerror=alert(1)>',
      'Celeste',
      'Hades',
    ])
    expect(select().value).toBe('')
    // Names are text, never markup.
    expect(document.querySelector('main img')).toBeNull()
  })

  it('asks for one game, and for all games again', async () => {
    commands.gamesList.mockResolvedValue(ok(library))
    await open()
    await field('Game').setValue('g2')
    await flushPromises()
    expect(lastAsked()).toEqual(['2026-12-28', '2027-01-03', 'UTC', 'g2'])
    expect(commands.statsDaily).toHaveBeenCalledTimes(2)

    await button('Previous week').trigger('click')
    await flushPromises()
    expect(lastAsked()).toEqual(['2026-12-21', '2026-12-27', 'UTC', 'g2'])

    await field('Game').setValue('')
    await flushPromises()
    expect(lastAsked()).toEqual(['2026-12-21', '2026-12-27', 'UTC', null])
  })

  it('does not change the totals', async () => {
    commands.gamesList.mockResolvedValue(ok(library))
    await open()
    await field('Game').setValue('g1')
    await flushPromises()
    expect(commands.statsTotals).toHaveBeenCalledTimes(1)
  })

  it('goes back to all games when the filtered game is deleted', async () => {
    commands.gamesList.mockResolvedValue(ok(library))
    await open()
    await field('Game').setValue('g2')
    await flushPromises()

    commands.gamesList.mockResolvedValue(ok(library.filter((g) => g.id !== 'g2')))
    emit('games-changed', { game_ids: ['g2'] })
    await flushPromises()
    expect(select().value).toBe('')
    expect(lastAsked()).toEqual(['2026-12-28', '2027-01-03', 'UTC', null])
  })
})

describe('the chart and its text alternative', () => {
  const WEEK = { from: '2026-12-28', to: '2027-01-03' }

  beforeEach(() => {
    commands.statsDaily.mockResolvedValue(
      ok(dailyStats(WEEK.from, WEEK.to, { '2026-12-30': 2.5 * HOUR, '2027-01-02': 45 * 60_000 })),
    )
  })

  it('names the range and the total in a caption that labels the picture', async () => {
    await open()
    const caption = document.querySelector('figcaption')!
    expect(caption.textContent).toBe(`Playtime per day, ${formatRange(WEEK)}: 3 h 15 m`)
    const svg = document.querySelector('figure svg')!
    expect(svg.getAttribute('role')).toBe('img')
    expect(document.getElementById(svg.getAttribute('aria-labelledby') ?? '')).toBe(caption)
    expect(svg.closest('figure')?.contains(document.querySelector('details'))).toBe(true)
  })

  it('draws a bar for each day with playtime and a tooltip for each day', async () => {
    await open()
    expect(document.querySelectorAll('rect.bar')).toHaveLength(2)
    const titles = [...document.querySelectorAll('svg title')].map((t) => t.textContent)
    expect(titles).toHaveLength(7)
    expect(titles[2]).toBe(`${formatDay('2026-12-30')}: 2 h 30 m`)
    expect(titles[0]).toBe(`${formatDay('2026-12-28')}: 0 m`)
  })

  it('has no style attribute, and nothing in the picture that takes the keyboard', async () => {
    await open()
    expect(document.querySelectorAll('main [style]')).toHaveLength(0)
    const svg = document.querySelector('figure svg')!
    expect(
      svg.querySelectorAll('a, button, input, select, textarea, [tabindex], foreignObject'),
    ).toHaveLength(0)
    expect(svg.hasAttribute('tabindex')).toBe(false)
  })

  it('holds a closed table with a row for each day, also the days with no play, and a total', async () => {
    await open()
    const details = document.querySelector('details')!
    expect(details.querySelector('summary')?.textContent).toBe('Show as table')
    expect(details.open).toBe(false)
    const rows = [...details.querySelectorAll('tbody tr')].map((tr) =>
      [...tr.children].map((cell) => cell.textContent),
    )
    expect(rows).toHaveLength(7)
    expect(rows[0]).toEqual([formatDay('2026-12-28'), '0 m'])
    expect(rows[2]).toEqual([formatDay('2026-12-30'), '2 h 30 m'])
    expect(rows[5]).toEqual([formatDay('2027-01-02'), '45 m'])
    expect(rows[6]).toEqual([formatDay('2027-01-03'), '0 m'])
    const total = [...details.querySelectorAll('tfoot tr')].map((tr) =>
      [...tr.children].map((cell) => cell.textContent),
    )
    expect(total).toEqual([['Total', '3 h 15 m']])
    expect(details.querySelector('caption')?.textContent?.trim()).toBe(
      `Playtime per day, ${formatRange(WEEK)}`,
    )
    // Rows are headed, so a screen reader says the date with each time.
    expect(details.querySelectorAll('tbody th[scope="row"]')).toHaveLength(7)
    expect(details.querySelectorAll('thead th[scope="col"]')).toHaveLength(2)
  })

  it('changes the chart, the caption and the table together when the range changes', async () => {
    await open()
    commands.statsDaily.mockImplementation(async (...args: unknown[]) =>
      ok(dailyStats(args[0] as string, args[1] as string, { '2026-12-15': 4 * HOUR })),
    )
    await button('Month').trigger('click')
    await flushPromises()
    const range = { from: '2026-12-01', to: '2026-12-31' }
    expect(document.querySelector('figcaption')?.textContent).toBe(
      `Playtime per day, ${formatRange(range)}: 4 h 0 m`,
    )
    expect(document.querySelectorAll('tbody tr')).toHaveLength(31)
    expect(document.querySelectorAll('rect.bar')).toHaveLength(1)
  })

  it('shows a day of 25 hours as it is', async () => {
    commands.statsDaily.mockResolvedValue(
      ok(dailyStats(WEEK.from, WEEK.to, { '2026-12-30': 25 * HOUR })),
    )
    await open()
    const row = [...document.querySelectorAll('tbody tr')][2]!
    expect(row.lastElementChild?.textContent).toBe('25 h 0 m')
    expect(document.querySelector('figcaption')?.textContent).toContain('25 h 0 m')
    expect(document.querySelectorAll('rect.bar')).toHaveLength(1)
  })

  it('shows 0 m, no bars and all the days when nothing was played', async () => {
    commands.statsDaily.mockResolvedValue(ok(dailyStats(WEEK.from, WEEK.to)))
    await open()
    expect(document.querySelector('figcaption')?.textContent).toContain(': 0 m')
    expect(document.querySelectorAll('rect.bar')).toHaveLength(0)
    expect(document.querySelectorAll('tbody tr')).toHaveLength(7)
  })
})

describe('the totals', () => {
  beforeEach(() => {
    commands.gamesList.mockResolvedValue(
      ok([game({ id: 'g1', name: 'Celeste' }), game({ id: 'g2', name: 'Hades' })]),
    )
    commands.statsTotals.mockResolvedValue(
      ok(
        totals([
          { game_id: 'g1', session_seconds: 1800 },
          { game_id: 'g2', session_seconds: 7200, imported_seconds: 3600 },
        ]),
      ),
    )
  })

  it('lists every game with its total and its imported time, longest first, and the sum', async () => {
    await open()
    expect(totalsRows()).toEqual([
      ['Hades', '3 h 0 m', '1 h 0 m'],
      ['Celeste', '30 m', 'None'],
    ])
    const section = document.querySelector('section[aria-labelledby="stats-totals"]')!
    expect(section.querySelector('.overall')?.textContent?.replace(/\s+/g, ' ').trim()).toBe(
      'All games: 3 h 30 m',
    )
  })

  it('says that imported time is in the totals but has no date and is not in the chart', async () => {
    await open()
    const note = document.querySelector('section[aria-labelledby="stats-totals"]')?.textContent
    expect(note).toContain('1 h 0 m of imported playtime')
    expect(note).toContain('Imported playtime has no date')
    expect(note).toContain('the chart below does not')
  })

  it('has no imported note when nothing was imported', async () => {
    commands.statsTotals.mockResolvedValue(ok(totals([{ game_id: 'g1', session_seconds: 60 }])))
    await open()
    expect(text()).not.toContain('imported playtime')
    expect(totalsRows()).toEqual([['Celeste', '1 m', 'None']])
  })

  it('says so when there are no games, and for a game the library does not know', async () => {
    commands.statsTotals.mockResolvedValue(ok(totals()))
    await open()
    expect(text()).toContain('No games yet.')

    app!.wrapper.unmount()
    resetStores()
    commands.statsTotals.mockResolvedValue(ok(totals([{ game_id: 'gone', session_seconds: 60 }])))
    await open()
    expect(totalsRows()).toEqual([['Unknown game', '1 m', 'None']])
  })

  it('adds the running time from the clock, and keeps adding it', async () => {
    commands.sessionsActive.mockResolvedValue(
      ok([runningSession({ game_id: 'g1', started_at: Date.now() - 10 * 60_000 })]),
    )
    await open()
    expect(totalsRows()[1]).toEqual(['Celeste', formatDuration(1800 + 600), 'None'])
    expect(text()).toContain('All games: 3 h 40 m')
    vi.advanceTimersByTime(60_000)
    await nextTick()
    expect(totalsRows()[1]?.[1]).toBe(formatDuration(1800 + 660))
    expect(text()).toContain('All games: 3 h 41 m')
  })

  it('does not let the total drop when a session ends before the new totals arrive', async () => {
    const started = Date.now() - 10 * 60_000
    commands.sessionsActive.mockResolvedValue(
      ok([runningSession({ id: 's1', game_id: 'g1', started_at: started })]),
    )
    await open()
    expect(totalsRows()[1]?.[1]).toBe('40 m')

    commands.statsTotals.mockReturnValue(new Promise(() => {})) // The reload does not answer yet.
    emit('session-ended', {
      session_id: 's1',
      game_id: 'g1',
      started_at: started,
      ended_at: Date.now(),
    })
    await nextTick()
    expect(totalsRows()[1]?.[1]).toBe('40 m') // The ended session moved from the clock into the total.
    expect(text()).toContain('All games: 3 h 40 m')

    // The core's numbers then replace the guess.
    commands.statsTotals.mockResolvedValue(
      ok(
        totals([
          { game_id: 'g1', session_seconds: 2400 },
          { game_id: 'g2', session_seconds: 7200, imported_seconds: 3600 },
        ]),
      ),
    )
    emit('games-changed', { game_ids: [] })
    await flushPromises()
    expect(totalsRows()[1]?.[1]).toBe('40 m')
  })
})

describe('refreshing', () => {
  it.each([
    ['session-started', { session_id: 's1', game_id: 'g1', started_at: 1 }],
    ['session-ended', { session_id: 's1', game_id: 'g1', started_at: 1, ended_at: 2 }],
    ['games-changed', { game_ids: ['g1'] }],
    ['core-resync', null],
  ] as const)('loads the chart and the totals again on %s', async (event, payload) => {
    await open()
    expect(commands.statsDaily).toHaveBeenCalledTimes(1)
    expect(commands.statsTotals).toHaveBeenCalledTimes(1)
    emit(event, payload)
    await flushPromises()
    expect(commands.statsDaily).toHaveBeenCalledTimes(2)
    expect(commands.statsTotals).toHaveBeenCalledTimes(2)
    expect(lastAsked()).toEqual(['2026-12-28', '2027-01-03', 'UTC', null])
  })

  it('shows what the core answers after the event', async () => {
    await open()
    expect(document.querySelectorAll('rect.bar')).toHaveLength(0)
    commands.statsDaily.mockResolvedValue(
      ok(dailyStats('2026-12-28', '2027-01-03', { '2026-12-31': HOUR })),
    )
    emit('games-changed', { game_ids: ['g1'] })
    await flushPromises()
    expect(document.querySelectorAll('rect.bar')).toHaveLength(1)
  })

  it('does nothing for the events after the page is closed', async () => {
    await open()
    await app!.router.push('library')
    await flushPromises()
    const before = commands.statsDaily.mock.calls.length
    emit('games-changed', { game_ids: [] })
    emit('session-started', { session_id: 's1', game_id: 'g1', started_at: 1 })
    await flushPromises()
    expect(commands.statsDaily).toHaveBeenCalledTimes(before)
  })

  it('loads the chart again every minute while a session runs, and not otherwise', async () => {
    await open()
    vi.advanceTimersByTime(10 * REFRESH_MS)
    await flushPromises()
    expect(commands.statsDaily).toHaveBeenCalledTimes(1) // Idle: no timer, no work.

    app!.wrapper.unmount()
    resetStores()
    commands.statsDaily.mockClear()
    commands.statsTotals.mockClear()
    commands.sessionsActive.mockResolvedValue(
      ok([runningSession({ game_id: 'g1', started_at: Date.now() - 1000 })]),
    )
    await open()
    expect(commands.statsDaily).toHaveBeenCalledTimes(1)
    vi.advanceTimersByTime(REFRESH_MS - 1)
    await flushPromises()
    expect(commands.statsDaily).toHaveBeenCalledTimes(1)
    vi.advanceTimersByTime(1)
    await flushPromises()
    expect(commands.statsDaily).toHaveBeenCalledTimes(2)
    vi.advanceTimersByTime(REFRESH_MS)
    await flushPromises()
    expect(commands.statsDaily).toHaveBeenCalledTimes(3)
    // The totals need no timer: the page adds the running time itself.
    expect(commands.statsTotals).toHaveBeenCalledTimes(1)
  })

  it('starts the minute timer when a session starts, and stops it when the session ends', async () => {
    await open()
    commands.sessionsActive.mockResolvedValue(
      ok([runningSession({ id: 's1', game_id: 'g1', started_at: Date.now() })]),
    )
    emit('session-started', { session_id: 's1', game_id: 'g1', started_at: Date.now() })
    await flushPromises()
    const afterStart = commands.statsDaily.mock.calls.length
    vi.advanceTimersByTime(REFRESH_MS)
    await flushPromises()
    expect(commands.statsDaily).toHaveBeenCalledTimes(afterStart + 1)

    emit('session-ended', {
      session_id: 's1',
      game_id: 'g1',
      started_at: Date.now() - REFRESH_MS,
      ended_at: Date.now(),
    })
    await flushPromises()
    const afterEnd = commands.statsDaily.mock.calls.length
    vi.advanceTimersByTime(5 * REFRESH_MS)
    await flushPromises()
    expect(commands.statsDaily).toHaveBeenCalledTimes(afterEnd)
  })

  it('stops the minute timer when the page closes', async () => {
    commands.sessionsActive.mockResolvedValue(
      ok([runningSession({ game_id: 'g1', started_at: Date.now() })]),
    )
    await open()
    await app!.router.push('library')
    await flushPromises()
    const before = commands.statsDaily.mock.calls.length
    vi.advanceTimersByTime(3 * REFRESH_MS)
    await flushPromises()
    expect(commands.statsDaily).toHaveBeenCalledTimes(before)
  })

  it('shows the answer to the newest question, however late the old one arrives', async () => {
    const week = deferred<unknown>()
    await open()
    commands.statsDaily.mockReturnValueOnce(week.promise)
    await button('Previous week').trigger('click')
    commands.statsDaily.mockImplementation(async (...args: unknown[]) =>
      ok(dailyStats(args[0] as string, args[1] as string, { '2026-12-10': 2 * HOUR })),
    )
    await button('Month').trigger('click')
    await flushPromises()
    expect(document.querySelectorAll('rect.bar')).toHaveLength(1)

    // The answer for the previous week comes last. It must not replace the month.
    week.resolve(ok(dailyStats('2026-12-21', '2026-12-27', { '2026-12-22': 9 * HOUR })))
    await flushPromises()
    expect(document.querySelectorAll('tbody tr')).toHaveLength(31)
    expect(document.querySelector('figcaption')?.textContent).toContain('2 h 0 m')
  })
})

describe('the controls', () => {
  it('are buttons and a select with names, which the keyboard reaches', async () => {
    await open()
    for (const name of ['Week', 'Month', 'Year', 'Previous week', 'Today']) {
      expect(hasButton(name), `button ${name}`).toBe(true)
    }
    expect(field('Game').element.tagName).toBe('SELECT')
    expect(document.querySelector('[role="group"][aria-label="Range"]')).not.toBeNull()
    // The visible words of a button are in its name, so "Previous" can be said as "Previous week".
    expect(button('Previous week').element.textContent?.trim()).toBe('Previous week')
  })
})
