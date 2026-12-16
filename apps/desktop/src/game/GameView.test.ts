import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { nextTick } from 'vue'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import { alerts, button, link, text } from '../test/dom'
import { commands, emit, fail, ok, resetCore } from '../test/core'
import { detail, launchConfig, matcher, runningSession } from '../test/fixtures'

vi.mock('../bindings', () => import('../test/core'))

let app: Awaited<ReturnType<typeof mountApp>>
beforeEach(() => {
  resetCore()
  commands.gamesGet.mockResolvedValue(ok(detail()))
})
afterEach(() => {
  app?.wrapper.unmount()
  resetStores()
  vi.useRealTimers()
})
const open = async (path = '/games/g1') => (app = await mountApp(path))

describe('the game page', () => {
  it('shows the game with its time, matchers and launch configs', async () => {
    commands.gamesGet.mockResolvedValue(
      ok(detail({ name: 'Hades', total_seconds: 7500, last_played_at: null })),
    )
    await open()
    expect(commands.gamesGet).toHaveBeenCalledWith('g1')
    const content = text()
    expect(content).toContain('Hades')
    expect(content).toContain('Playtime: 2 h 5 m')
    expect(content).toContain('Last played: Never')
    expect(content).toContain('Hades.exe')
    expect(content).toContain('/games/Hades/Hades.exe')
  })

  it('has a link back to the library that works', async () => {
    await open()
    const back = link('Library')
    expect(back.attributes('href')).toBe('/')
    await back.trigger('click')
    await flushPromises()
    expect(app.router.route.name).toBe('library')
  })

  it('says that the game was not found, with the way back, for game.not_found', async () => {
    commands.gamesGet.mockResolvedValue(fail('game.not_found', 'Game not found', { id: 'g1' }))
    await open()
    expect(text()).toContain('Game not found')
    expect(link('Library')).toBeDefined()
    expect(alerts()).toEqual([])
  })

  it('shows other load errors in an alert, with a retry', async () => {
    commands.gamesGet.mockResolvedValue(fail('internal.database', 'Database error'))
    await open()
    expect(alerts()[0]).toContain('The game could not be loaded. Database error')
    commands.gamesGet.mockResolvedValue(ok(detail({ name: 'Hades' })))
    await button('Try again').trigger('click')
    await flushPromises()
    expect(text()).toContain('Hades')
    expect(alerts()).toEqual([])
  })

  it('shows Playing with the running time added to the total', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval', 'Date'] })
    vi.setSystemTime(new Date('2026-12-15T12:00:00Z'))
    commands.gamesGet.mockResolvedValue(ok(detail({ total_seconds: 3600 })))
    commands.sessionsActive.mockResolvedValue(
      ok([runningSession({ started_at: Date.now() - 65_000 })]),
    )
    await open()
    expect(text()).toContain('Playing 0:01:05')
    expect(text()).toContain('Playtime: 1 h 1 m')
    expect(text()).toContain('Last played: now')
    vi.advanceTimersByTime(1000)
    await nextTick()
    expect(text()).toContain('Playing 0:01:06')
  })
})

describe('the game page follows the core', () => {
  it('loads again when this game changed', async () => {
    await open()
    commands.gamesGet.mockResolvedValue(ok(detail({ name: 'Renamed elsewhere' })))
    emit('games-changed', { game_ids: ['g1'] })
    await flushPromises()
    expect(text()).toContain('Renamed elsewhere')
  })

  it('does not load again for another game', async () => {
    await open()
    commands.gamesGet.mockClear()
    emit('games-changed', { game_ids: ['other'] })
    await flushPromises()
    expect(commands.gamesGet).not.toHaveBeenCalled()
  })

  it('loads again when a session of this game ended, for the new total', async () => {
    await open()
    commands.gamesGet.mockResolvedValue(ok(detail({ total_seconds: 1800 })))
    emit('session-ended', { session_id: 's1', game_id: 'g1', started_at: 0, ended_at: 1 })
    await flushPromises()
    expect(text()).toContain('Playtime: 30 m')
  })

  it('loads again on core-resync', async () => {
    await open()
    commands.gamesGet.mockResolvedValue(ok(detail({ matchers: [matcher({ value: 'New.exe' })] })))
    emit('core-resync')
    await flushPromises()
    expect(text()).toContain('New.exe')
  })

  it('shows "not found" when the game is deleted from somewhere else', async () => {
    await open()
    commands.gamesGet.mockResolvedValue(fail('game.not_found', 'Game not found'))
    emit('games-changed', { game_ids: ['g1'] })
    await flushPromises()
    expect(text()).toContain('Game not found')
  })

  it('keeps showing the game when a refresh fails', async () => {
    await open()
    commands.gamesGet.mockResolvedValue(fail('internal.io', 'File system error'))
    emit('core-resync')
    await flushPromises()
    expect(text()).toContain('Hades')
  })

  it('stops listening when the page closes', async () => {
    await open()
    await link('Library').trigger('click')
    await flushPromises()
    commands.gamesGet.mockClear()
    emit('games-changed', { game_ids: ['g1'] })
    await flushPromises()
    expect(commands.gamesGet).not.toHaveBeenCalled()
  })

  it('loads the other game when the route changes from one game to another', async () => {
    await open()
    commands.gamesGet.mockResolvedValue(ok(detail({ id: 'g2', name: 'Celeste' })))
    await app.router.push('game', { id: 'g2' })
    await flushPromises()
    expect(commands.gamesGet).toHaveBeenLastCalledWith('g2')
    expect(text()).toContain('Celeste')
  })
})

describe('launch config of a deleted default', () => {
  it('shows what the core sends after a delete', async () => {
    commands.gamesGet.mockResolvedValue(
      ok(
        detail({
          launch_configs: [
            launchConfig({ id: 'c1', name: 'Main', is_default: true }),
            launchConfig({ id: 'c2', name: 'Alt', is_default: false }),
          ],
        }),
      ),
    )
    await open()
    commands.launchConfigsDelete.mockResolvedValue(ok(null))
    commands.gamesGet.mockResolvedValue(
      ok(detail({ launch_configs: [launchConfig({ id: 'c2', name: 'Alt', is_default: true })] })),
    )
    await button('Delete launch config Main').trigger('click')
    await flushPromises()
    expect(commands.launchConfigsDelete).toHaveBeenCalledWith('c1')
    expect(text()).not.toContain('Main')
    expect(text()).toContain('Alt')
  })
})
