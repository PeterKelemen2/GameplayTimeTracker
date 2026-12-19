import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { cloudStatus, userGame } from '../cloud/fixtures'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import { commands, emit, fail, ok, resetCore } from '../test/core'
import { hasButton, text } from '../test/dom'
import { detail } from '../test/fixtures'

vi.mock('../bindings', () => import('../test/core'))

let app: Awaited<ReturnType<typeof mountApp>>
beforeEach(() => {
  resetCore()
  commands.gamesGet.mockResolvedValue(ok(detail()))
})
afterEach(() => {
  app.wrapper.unmount()
  resetStores()
})
const line = (): string => text(document.querySelector('.cloud-line') ?? document.body)

describe('the Cloud line of the game page', () => {
  it('is absent without an account', async () => {
    app = await mountApp('/games/g1')
    expect(document.querySelector('.cloud-line')).toBeNull()
  })

  it('offers Identify… for a game that needs identifying', async () => {
    commands.cloudStatus.mockResolvedValue(ok(cloudStatus()))
    commands.cloudGamesUnidentified.mockResolvedValue(ok([{ game_id: 'g1', name: 'Hades' }]))
    app = await mountApp('/games/g1')
    expect(line()).toContain('not identified')
    expect(hasButton('Identify…')).toBe(true)
  })

  it('names the mapped user game and offers Change…', async () => {
    commands.cloudStatus.mockResolvedValue(ok(cloudStatus()))
    commands.cloudGameMapping.mockResolvedValue(ok({ user_game_id: 'u1' }))
    commands.cloudUserGames.mockResolvedValue(
      ok([userGame({ id: 'u0', display_name: 'Other' }), userGame({ display_name: 'Hades II' })]),
    )
    app = await mountApp('/games/g1')
    expect(commands.cloudGameMapping).toHaveBeenCalledWith('g1')
    expect(line()).toContain('identified as Hades II')
    expect(hasButton('Change…')).toBe(true)

    // A sync event reads the mapping again, but asks the server for the name only when it changed.
    emit('cloud-sync-changed', { status: 'active', pending: 0 })
    await flushPromises()
    expect(commands.cloudGameMapping).toHaveBeenCalledTimes(2)
    expect(commands.cloudUserGames).toHaveBeenCalledTimes(1)
  })

  it('still says identified when the name cannot be read', async () => {
    commands.cloudStatus.mockResolvedValue(ok(cloudStatus()))
    commands.cloudGameMapping.mockResolvedValue(ok({ user_game_id: 'u1' }))
    commands.cloudUserGames.mockResolvedValue(fail('cloud.unreachable'))
    app = await mountApp('/games/g1')
    expect(line()).toContain('identified (synced with the server)')
    expect(hasButton('Change…')).toBe(true)
  })

  it('says it waits for the server when the game is neither mapped nor listed', async () => {
    commands.cloudStatus.mockResolvedValue(ok(cloudStatus()))
    app = await mountApp('/games/g1')
    expect(line()).toContain('waiting for the server')
    expect(hasButton('Identify…')).toBe(true)
  })
})
