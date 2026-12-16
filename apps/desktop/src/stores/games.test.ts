import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { commands, emit, fail, listenerCount, ok, resetCore } from '../test/core'
import { game } from '../test/fixtures'
import { createGames, type GamesStore } from './games'

vi.mock('../bindings', () => import('../test/core'))

let store: GamesStore
beforeEach(() => {
  resetCore()
  store = createGames()
})
afterEach(() => store.stop())

describe('games store', () => {
  it('loads the games on start', async () => {
    commands.gamesList.mockResolvedValue(ok([game({ name: 'Celeste', id: 'g2' })]))
    expect(store.state.loaded).toBe(false)
    await store.start()
    expect(store.state.loaded).toBe(true)
    expect(store.state.games.map((g) => g.name)).toEqual(['Celeste'])
    expect(store.byId('g2')?.name).toBe('Celeste')
  })

  it('listens before it loads, so no event is missed during the load', async () => {
    let listenersAtLoad = 0
    commands.gamesList.mockImplementation(async () => {
      listenersAtLoad = listenerCount('games-changed') + listenerCount('session-ended')
      return ok([])
    })
    await store.start()
    expect(listenersAtLoad).toBe(2)
  })

  it('starts only once', async () => {
    await Promise.all([store.start(), store.start()])
    expect(commands.gamesList).toHaveBeenCalledTimes(1)
    expect(listenerCount('games-changed')).toBe(1)
  })

  it('loads again on games-changed', async () => {
    await store.start()
    commands.gamesList.mockResolvedValue(ok([game({ name: 'Renamed' })]))
    emit('games-changed', { game_ids: ['g1'] })
    await flushPromises()
    expect(store.state.games[0]?.name).toBe('Renamed')
  })

  it('loads again on core-resync', async () => {
    await store.start()
    commands.gamesList.mockResolvedValue(ok([game({ name: 'After resync' })]))
    emit('core-resync')
    await flushPromises()
    expect(store.state.games[0]?.name).toBe('After resync')
  })

  it('adds an ended session to the total at once, and then takes the totals of the core', async () => {
    commands.gamesList.mockResolvedValue(ok([game({ total_seconds: 600 })]))
    await store.start()

    let answer!: (value: ReturnType<typeof ok>) => void
    commands.gamesList.mockReturnValue(new Promise((resolve) => (answer = resolve)))
    emit('session-ended', {
      session_id: 's1',
      game_id: 'g1',
      started_at: 1_000_000,
      ended_at: 1_000_000 + 125_000,
    })
    expect(store.state.games[0]).toMatchObject({ total_seconds: 725, last_played_at: 1_125_000 })

    answer(ok([game({ total_seconds: 726, last_played_at: 1_125_900 })]))
    await flushPromises()
    expect(store.state.games[0]).toMatchObject({ total_seconds: 726, last_played_at: 1_125_900 })
  })

  it('ignores a session that ended for a game it does not know', async () => {
    await store.start()
    emit('session-ended', { session_id: 's1', game_id: 'nope', started_at: 0, ended_at: 1000 })
    await flushPromises()
    expect(store.state.games).toEqual([])
  })

  it('keeps the newest answer when an older one arrives later', async () => {
    await store.start()
    const answers: ((value: ReturnType<typeof ok>) => void)[] = []
    commands.gamesList.mockImplementation(() => new Promise((resolve) => answers.push(resolve)))
    emit('games-changed', { game_ids: ['g1'] })
    emit('games-changed', { game_ids: ['g1'] })
    answers[1]?.(ok([game({ name: 'New' })]))
    await flushPromises()
    answers[0]?.(ok([game({ name: 'Old' })]))
    await flushPromises()
    expect(store.state.games[0]?.name).toBe('New')
  })

  it('records the error when the load fails, and recovers on the next load', async () => {
    commands.gamesList.mockResolvedValue(fail('internal.database', 'Database error'))
    await store.start()
    expect(store.state.error?.code).toBe('internal.database')
    expect(store.state.loaded).toBe(false)

    commands.gamesList.mockResolvedValue(ok([game()]))
    await store.reload()
    expect(store.state.error).toBeNull()
    expect(store.state.loaded).toBe(true)
  })

  it('still loads when an event cannot be registered, and logs it', async () => {
    const { events } = await import('../test/core')
    const log = vi.spyOn(console, 'error').mockImplementation(() => {})
    events.gamesChanged.listen.mockRejectedValueOnce(new Error('no bridge'))
    commands.gamesList.mockResolvedValue(ok([game()]))
    await store.start()
    expect(store.state.loaded).toBe(true)
    expect(log).toHaveBeenCalledWith('Cannot listen to a core event', expect.any(Error))
    expect(listenerCount('session-ended')).toBe(1) // The others still listen.
    log.mockRestore()
  })

  it('stops listening on stop()', async () => {
    await store.start()
    store.stop()
    expect(listenerCount('games-changed')).toBe(0)
    expect(listenerCount('session-ended')).toBe(0)
    expect(listenerCount('core-resync')).toBe(0)
  })
})
