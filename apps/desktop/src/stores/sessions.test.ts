import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { commands, emit, listenerCount, ok, resetCore } from '../test/core'
import { runningSession } from '../test/fixtures'
import { createActiveSessions, type ActiveSessionsStore } from './sessions'

vi.mock('../bindings', () => import('../test/core'))

let store: ActiveSessionsStore
beforeEach(() => {
  resetCore()
  store = createActiveSessions()
})
afterEach(() => store.stop())

describe('active sessions store', () => {
  it('restores the running sessions when it starts', async () => {
    commands.sessionsActive.mockResolvedValue(
      ok([
        runningSession({ id: 's1', game_id: 'g1', started_at: 111 }),
        runningSession({ id: 's2', game_id: 'g2', started_at: 222 }),
      ]),
    )
    expect(store.anyRunning.value).toBe(false)
    await store.start()
    expect(store.startedAt('g1')).toBe(111)
    expect(store.startedAt('g2')).toBe(222)
    expect(store.startedAt('g3')).toBeUndefined()
    expect(store.anyRunning.value).toBe(true)
  })

  it('adds a session on session-started', async () => {
    await store.start()
    emit('session-started', { session_id: 's1', game_id: 'g1', started_at: 5000 })
    expect(store.startedAt('g1')).toBe(5000)
    expect(store.anyRunning.value).toBe(true)
  })

  it('removes a session on session-ended', async () => {
    commands.sessionsActive.mockResolvedValue(ok([runningSession({ id: 's1' })]))
    await store.start()
    emit('session-ended', { session_id: 's1', game_id: 'g1', started_at: 1, ended_at: 2 })
    expect(store.startedAt('g1')).toBeUndefined()
    expect(store.anyRunning.value).toBe(false)
  })

  it('keeps a newer session when the end of an older one arrives late', async () => {
    await store.start()
    emit('session-started', { session_id: 's2', game_id: 'g1', started_at: 9000 })
    emit('session-ended', { session_id: 's1', game_id: 'g1', started_at: 1, ended_at: 2 })
    expect(store.startedAt('g1')).toBe(9000)
  })

  it('loads everything again on core-resync', async () => {
    await store.start()
    commands.sessionsActive.mockResolvedValue(
      ok([runningSession({ id: 's7', game_id: 'g7', started_at: 777 })]),
    )
    emit('core-resync')
    await flushPromises()
    expect(store.startedAt('g7')).toBe(777)
  })

  it('does not lose an event that arrives while the first load runs', async () => {
    let answer!: (value: ReturnType<typeof ok>) => void
    commands.sessionsActive.mockReturnValueOnce(new Promise((resolve) => (answer = resolve)))
    const starting = store.start()
    await flushPromises() // The listeners are registered and the load is waiting.

    // The core ends a session right after it answered with the old state: the answer is out of date.
    commands.sessionsActive.mockResolvedValue(ok([]))
    emit('session-ended', { session_id: 's1', game_id: 'g1', started_at: 1, ended_at: 2 })
    answer(ok([runningSession({ id: 's1', game_id: 'g1', started_at: 1 })]))
    await starting
    await flushPromises()

    expect(store.startedAt('g1')).toBeUndefined()
  })

  it('records the error when the load fails', async () => {
    commands.sessionsActive.mockRejectedValue(new Error('no bridge'))
    await store.start()
    expect(store.state.error?.message).toBe('no bridge')
    expect(store.state.loaded).toBe(false)
  })

  it('stops listening on stop()', async () => {
    await store.start()
    store.stop()
    expect(listenerCount('session-started')).toBe(0)
    expect(listenerCount('session-ended')).toBe(0)
    expect(listenerCount('core-resync')).toBe(0)
  })
})
