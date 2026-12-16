import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { nextTick } from 'vue'
import { commands, emit, ok, resetCore } from '../test/core'
import { game, runningSession } from '../test/fixtures'
import { useGameClock } from './playtime'
import { resetStores, startStores, useActiveSessions, useGames, useNow, useSettings } from './index'

vi.mock('../bindings', () => import('../test/core'))

const START = new Date('2026-12-15T12:00:00Z')

beforeEach(() => {
  resetCore()
  vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval', 'Date'] })
  vi.setSystemTime(START)
})
afterEach(() => {
  resetStores()
  vi.useRealTimers()
})

describe('startStores', () => {
  it('loads games, running sessions and settings', async () => {
    commands.gamesList.mockResolvedValue(ok([game()]))
    commands.sessionsActive.mockResolvedValue(ok([runningSession()]))
    commands.settingsGetAll.mockResolvedValue(ok({ 'ui.reduced_motion': true }))
    await startStores()
    expect(useGames().state.games).toHaveLength(1)
    expect(useActiveSessions().startedAt('g1')).toBeDefined()
    expect(useSettings().reducedMotion.value).toBe(true)
  })

  it('reloads all three on core-resync', async () => {
    await startStores()
    commands.gamesList.mockResolvedValue(ok([game({ name: 'After' })]))
    commands.sessionsActive.mockResolvedValue(ok([runningSession({ game_id: 'g1' })]))
    commands.settingsGetAll.mockResolvedValue(ok({ 'ui.reduced_motion': true }))
    emit('core-resync')
    await flushPromises()
    expect(useGames().state.games[0]?.name).toBe('After')
    expect(useActiveSessions().startedAt('g1')).toBeDefined()
    expect(useSettings().reducedMotion.value).toBe(true)
  })

  it('reloads the settings on settings-changed', async () => {
    await startStores()
    expect(useSettings().reducedMotion.value).toBe(false)
    commands.settingsGetAll.mockResolvedValue(ok({ 'ui.reduced_motion': true }))
    emit('settings-changed', { keys: ['ui.reduced_motion'] })
    await flushPromises()
    expect(useSettings().reducedMotion.value).toBe(true)
  })
})

describe('useNow', () => {
  it('ticks only while a session is running', async () => {
    await startStores()
    expect(vi.getTimerCount()).toBe(0)

    emit('session-started', { session_id: 's1', game_id: 'g1', started_at: Date.now() })
    expect(vi.getTimerCount()).toBe(1)
    const now = useNow()
    const before = now.value
    vi.advanceTimersByTime(3000)
    expect(now.value).toBe(before + 3000)

    emit('session-ended', {
      session_id: 's1',
      game_id: 'g1',
      started_at: before,
      ended_at: now.value,
    })
    expect(vi.getTimerCount()).toBe(0)
  })

  it('stays idle when the window opens and no session is running', async () => {
    await startStores()
    await nextTick()
    expect(vi.getTimerCount()).toBe(0)
  })

  it('ticks from the start when the window opens during a session', async () => {
    commands.sessionsActive.mockResolvedValue(
      ok([runningSession({ started_at: Date.now() - 60_000 })]),
    )
    await startStores()
    expect(vi.getTimerCount()).toBe(1)
  })
})

describe('useGameClock', () => {
  it('adds the running session to the total of the core', async () => {
    commands.sessionsActive.mockResolvedValue(
      ok([runningSession({ game_id: 'g1', started_at: Date.now() - 90_000 })]),
    )
    await startStores()
    const clock = useGameClock('g1', 3600)
    expect(clock.running.value).toBe(true)
    expect(clock.elapsedSeconds.value).toBe(90)
    expect(clock.totalWithRunning.value).toBe(3690)

    vi.advanceTimersByTime(5000)
    expect(clock.elapsedSeconds.value).toBe(95)
    expect(clock.totalWithRunning.value).toBe(3695)
  })

  it('is the total of the core when the game does not run', async () => {
    await startStores()
    const clock = useGameClock('g1', 3600)
    expect(clock.running.value).toBe(false)
    expect(clock.elapsedSeconds.value).toBe(0)
    expect(clock.totalWithRunning.value).toBe(3600)
  })

  it('never shows a negative time, even if the clock is behind the start', async () => {
    commands.sessionsActive.mockResolvedValue(
      ok([runningSession({ game_id: 'g1', started_at: Date.now() + 5000 })]),
    )
    await startStores()
    expect(useGameClock('g1', 0).elapsedSeconds.value).toBe(0)
  })
})
