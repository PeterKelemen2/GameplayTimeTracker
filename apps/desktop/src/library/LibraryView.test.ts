import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { nextTick } from 'vue'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import { alerts, button, text } from '../test/dom'
import { commands, emit, fail, ok, resetCore } from '../test/core'
import { game, runningSession } from '../test/fixtures'
import { CARDS } from './cards'

vi.mock('../bindings', () => import('../test/core'))
vi.mock('@tauri-apps/api/core', () => ({
  convertFileSrc: (path: string) => `asset://localhost/${path}`,
}))

type App = Awaited<ReturnType<typeof mountApp>>
let app: App | undefined
const mount = async (options?: { waitForStores: boolean }) => (app = await mountApp('/', options))

beforeEach(resetCore)
afterEach(() => {
  app?.wrapper.unmount()
  app = undefined
  resetStores()
  vi.useRealTimers()
})

const relative = (amount: number, unit: Intl.RelativeTimeFormatUnit) =>
  new Intl.RelativeTimeFormat(undefined, { numeric: 'auto' }).format(amount, unit)
const DAY = 24 * 3600 * 1000

describe('library with games', () => {
  beforeEach(() => {
    commands.gamesList.mockResolvedValue(
      ok([
        game({
          id: 'g1',
          name: 'Hades',
          total_seconds: 12 * 3600 + 5 * 60,
          last_played_at: Date.now() - 3 * DAY,
        }),
        game({ id: 'g2', name: 'Celeste', total_seconds: 30 }),
      ]),
    )
  })

  it('shows a card per game with its name, playtime and last played', async () => {
    const { wrapper } = await mount()
    const cards = wrapper.findAll('.card')
    expect(cards).toHaveLength(2)
    expect(cards[0]?.text()).toContain('Hades')
    expect(cards[0]?.text()).toContain('Playtime: 12 h 5 m')
    expect(cards[0]?.text()).toContain(`Last played: ${relative(-3, 'day')}`)
    expect(cards[1]?.text()).toContain('Celeste')
    expect(cards[1]?.text()).toContain('Playtime: < 1 m')
    expect(cards[1]?.text()).toContain('Last played: Never')
    expect(cards[0]?.text()).not.toContain('Playing')
  })

  it('makes each card a real link to the game page', async () => {
    const { wrapper, router } = await mount()
    const card = wrapper.get('a.card__link')
    expect(card.attributes('href')).toBe('/games/g1')
    await card.trigger('click')
    await flushPromises()
    expect(router.route.name).toBe('game')
    expect(router.route.path).toBe('/games/g1')
  })

  it('uses a neutral tile with the first letter of the name, hidden from screen readers', async () => {
    const { wrapper } = await mount()
    const tile = wrapper.get('.card__tile')
    expect(tile.text()).toBe('H')
    expect(tile.attributes('aria-hidden')).toBe('true')
  })

  it("reads the list again when a game's images change", async () => {
    const { wrapper } = await mount()
    commands.gamesList.mockResolvedValue(ok([game({ icon_file: '/images/g1/icon.0123abcd.png' })]))
    emit('assets-changed', { game_id: 'g1' })
    await flushPromises()
    expect(wrapper.get('.card__tile img').attributes('src')).toBe(
      'asset://localhost//images/g1/icon.0123abcd.png',
    )
  })

  it('shows a new game when the core says that games changed', async () => {
    const { wrapper } = await mount()
    commands.gamesList.mockResolvedValue(ok([game({ id: 'g3', name: 'Tunic' })]))
    emit('games-changed', { game_ids: ['g3'] })
    await flushPromises()
    expect(wrapper.findAll('.card')).toHaveLength(1)
    expect(wrapper.text()).toContain('Tunic')
  })

  it('does not show the empty state', async () => {
    await mount()
    expect(text()).not.toContain('No games yet')
  })
})

describe('library without games', () => {
  it('explains how to add a game', async () => {
    await mount()
    const content = text()
    expect(content).toContain('No games yet')
    expect(content).toContain('Add game')
    expect(content).toContain('process matchers')
  })

  it('says which shortcuts can be added, and that a launcher shortcut needs a matcher', async () => {
    await mount()
    const content = text()
    for (const extension of ['.lnk', '.url', '.desktop']) {
      expect(content).toContain(extension)
    }
    expect(content).toContain('adds no process matcher')
  })
})

describe('library while loading and when loading fails', () => {
  it('says that it is loading before the first answer, not that there are no games', async () => {
    commands.gamesList.mockReturnValue(new Promise(() => {}))
    const { wrapper } = await mount({ waitForStores: false })
    expect(wrapper.text()).toContain('Loading your games')
    expect(wrapper.text()).not.toContain('No games yet')
  })

  it('shows the error with a retry that loads again', async () => {
    commands.gamesList.mockResolvedValue(fail('internal.database', 'Database error'))
    const { wrapper } = await mount()
    expect(alerts()).toEqual([
      expect.stringContaining('Your games could not be loaded. Database error'),
    ])

    commands.gamesList.mockResolvedValue(ok([game({ name: 'Hades' })]))
    await button('Try again').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual([])
    expect(wrapper.text()).toContain('Hades')
  })
})

describe('a running game', () => {
  const STARTED = new Date('2026-12-15T12:00:00Z')

  beforeEach(() => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval', 'Date'] })
    vi.setSystemTime(STARTED)
    commands.gamesList.mockResolvedValue(
      ok([
        game({ id: 'g1', name: 'Hades', total_seconds: 3600 }),
        game({ id: 'g2', name: 'Celeste' }),
      ]),
    )
    commands.sessionsActive.mockResolvedValue(
      ok([runningSession({ game_id: 'g1', started_at: STARTED.getTime() - 65_000 })]),
    )
  })

  it('shows Playing with the clock, and only on the card of that game', async () => {
    const { wrapper } = await mount()
    const [hades, celeste] = wrapper.findAll('.card')
    expect(hades?.text()).toContain('Playing')
    expect(hades?.text()).toContain('0:01:05')
    expect(hades?.classes()).toContain('card--running')
    expect(celeste?.text()).not.toContain('Playing')
  })

  it('moves the clock on every second', async () => {
    const { wrapper } = await mount()
    vi.advanceTimersByTime(1000)
    await nextTick()
    expect(wrapper.get('.card').text()).toContain('0:01:06')
    vi.advanceTimersByTime(54_000)
    await nextTick()
    expect(wrapper.get('.card').text()).toContain('0:02:00')
  })

  it('adds the running time to the total of the core', async () => {
    const { wrapper } = await mount()
    expect(wrapper.get('.card').text()).toContain('Playtime: 1 h 1 m') // 3600 s + 65 s
    vi.advanceTimersByTime(60_000)
    await nextTick()
    expect(wrapper.get('.card').text()).toContain('Playtime: 1 h 2 m')
  })

  it('shows Playing for a session that starts while the window is open', async () => {
    const { wrapper } = await mount()
    const celeste = () => wrapper.findAll('.card')[1]
    expect(celeste()?.text()).not.toContain('Playing')
    emit('session-started', { session_id: 's9', game_id: 'g2', started_at: Date.now() })
    await nextTick()
    expect(celeste()?.text()).toContain('Playing')
    expect(celeste()?.text()).toContain('0:00:00')
    vi.advanceTimersByTime(2000)
    await nextTick()
    expect(celeste()?.text()).toContain('0:00:02')
  })

  it('stops the clock and keeps the time in the total when the session ends', async () => {
    const { wrapper } = await mount()
    vi.advanceTimersByTime(55_000) // 2 minutes in
    await nextTick()
    commands.gamesList.mockResolvedValue(
      ok([game({ id: 'g1', name: 'Hades', total_seconds: 3720, last_played_at: Date.now() })]),
    )
    emit('session-ended', {
      session_id: 's1',
      game_id: 'g1',
      started_at: STARTED.getTime() - 65_000,
      ended_at: Date.now(),
    })
    await nextTick()
    const card = wrapper.get('.card')
    expect(card.text()).not.toContain('Playing')
    expect(card.text()).toContain('Playtime: 1 h 2 m')
    await flushPromises()
    expect(card.text()).toContain('Playtime: 1 h 2 m')
    expect(card.text()).toContain('Last played: ' + relative(0, 'second'))
    expect(vi.getTimerCount()).toBe(1) // Only the minute clock of the dates is left.
  })
})

/** The layouts whose card shows in the library. */
const used = (wrapper: App['wrapper']) =>
  Object.entries(CARDS)
    .filter(([, card]) => wrapper.findComponent(card).exists())
    .map(([layout]) => layout)

describe('the layout', () => {
  const GAMES = [game({ id: 'g1', name: 'Hades' }), game({ id: 'g2', name: 'Celeste' })]
  beforeEach(() => {
    commands.gamesList.mockResolvedValue(ok(GAMES))
  })

  it('is the horizontal one on a new install', async () => {
    const { wrapper } = await mount()
    expect(used(wrapper)).toEqual(['horizontal'])
    expect(wrapper.findAllComponents(CARDS.horizontal)).toHaveLength(2)
    expect(wrapper.get('ul.cards').classes()).toContain('cards--horizontal')
  })

  it.each(['horizontal', 'vertical', 'compact'] as const)(
    'shows the %s card for each game, in the grid that suits it',
    async (layout) => {
      commands.settingsGetAll.mockResolvedValue(ok({ 'ui.layout': layout }))
      const { wrapper } = await mount()
      expect(used(wrapper)).toEqual([layout])
      expect(wrapper.findAllComponents(CARDS[layout])).toHaveLength(2)
      expect(wrapper.get('ul.cards').classes()).toContain(`cards--${layout}`)
      expect(wrapper.text()).toContain('Hades')
      expect(wrapper.text()).toContain('Celeste')
    },
  )

  it('switches the cards when the setting changes, without a reload', async () => {
    const { wrapper } = await mount()
    expect(used(wrapper)).toEqual(['horizontal'])
    for (const layout of ['vertical', 'compact', 'horizontal'] as const) {
      commands.settingsGetAll.mockResolvedValue(ok({ 'ui.layout': layout }))
      emit('settings-changed', { keys: ['ui.layout'] })
      await flushPromises()
      expect(used(wrapper)).toEqual([layout])
      expect(wrapper.get('ul.cards').classes()).toContain(`cards--${layout}`)
      expect(wrapper.findAll('.card')).toHaveLength(2)
    }
  })

  it('shows the horizontal cards for a layout that this version does not know', async () => {
    commands.settingsGetAll.mockResolvedValue(ok({ 'ui.layout': 'constructor' }))
    const { wrapper } = await mount()
    expect(used(wrapper)).toEqual(['horizontal'])
  })
})
