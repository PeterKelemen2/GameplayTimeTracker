import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { cloudStatus } from '../cloud/fixtures'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import { commands, ok, resetCore } from '../test/core'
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

  it('offers Change… for an identified game', async () => {
    commands.cloudStatus.mockResolvedValue(ok(cloudStatus()))
    app = await mountApp('/games/g1')
    expect(line()).toContain('identified')
    expect(hasButton('Change…')).toBe(true)
  })
})
