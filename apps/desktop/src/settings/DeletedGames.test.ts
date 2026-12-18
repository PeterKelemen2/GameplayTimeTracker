import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import { commands, emit, fail, ok, resetCore } from '../test/core'
import { alerts, button, hasButton, text } from '../test/dom'

vi.mock('../bindings', () => import('../test/core'))

let app: Awaited<ReturnType<typeof mountApp>>
const deleted = (id: string, name: string) => ({
  id,
  name,
  sgdb_id: null,
  icon_file: null,
  session_count: 3,
  total_seconds: 7200,
  snapshot_count: 2,
})
const part = (): string => {
  const found = document.querySelector<HTMLElement>('[aria-labelledby="settings-deleted"]')
  if (!found) throw new Error('no Deleted games part')
  return text(found)
}

beforeEach(() => {
  resetCore()
  commands.gamesListDeleted.mockResolvedValue(ok([deleted('d1', 'Old Game')]))
})
afterEach(() => {
  app.wrapper.unmount()
  resetStores()
})
async function open(): Promise<void> {
  app = await mountApp('/settings')
  await flushPromises()
}

describe('Deleted games', () => {
  it('lists the name, sessions, time and snapshots', async () => {
    await open()
    expect(part()).toContain('Old Game')
    expect(part()).toContain('3 sessions')
    expect(part()).toContain('2 h 0 m')
    expect(part()).toContain('2 snapshots')
  })

  it('says when there is none', async () => {
    commands.gamesListDeleted.mockResolvedValue(ok([]))
    await open()
    expect(part()).toContain('No deleted games')
  })

  it('restores a game and reloads', async () => {
    commands.gamesRestore.mockResolvedValue(ok({}))
    await open()
    commands.gamesListDeleted.mockResolvedValue(ok([]))
    await button('Restore Old Game').trigger('click')
    await flushPromises()
    expect(commands.gamesRestore).toHaveBeenCalledWith('d1')
    expect(part()).toContain('Restored “Old Game”')
    expect(part()).toContain('No deleted games')
  })

  it('names the other game on a restore conflict', async () => {
    commands.gamesRestore.mockResolvedValue(
      fail('game.conflict', 'The game “Other” has this program.'),
    )
    await open()
    await button('Restore Old Game').trigger('click')
    await flushPromises()
    expect(alerts().join(' ')).toContain('“Other”')
    expect(hasButton('Restore Old Game')).toBe(true)
  })

  it('purges through the native dialog and shows nothing for declined', async () => {
    commands.gamesPurgeViaDialog.mockResolvedValue(ok('declined'))
    await open()
    await button('Purge… Old Game').trigger('click')
    await flushPromises()
    expect(commands.gamesPurgeViaDialog).toHaveBeenCalledWith('d1')
    expect(part()).not.toContain('Purged')
    commands.gamesPurgeViaDialog.mockResolvedValue(ok('purged'))
    await button('Purge… Old Game').trigger('click')
    await flushPromises()
    expect(part()).toContain('Purged “Old Game”')
  })

  it('reloads on games-changed', async () => {
    await open()
    commands.gamesListDeleted.mockResolvedValue(ok([deleted('d2', 'Newer')]))
    emit('games-changed', { game_ids: [] })
    await flushPromises()
    expect(part()).toContain('Newer')
  })
})
