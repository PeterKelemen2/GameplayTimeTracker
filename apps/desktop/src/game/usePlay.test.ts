import { flushPromises } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { IpcError } from '../ipc'
import { commands, fail, ok, resetCore } from '../test/core'
import { playMessage, usePlay } from './usePlay'

vi.mock('../bindings', () => import('../test/core'))

beforeEach(() => resetCore())

describe('usePlay', () => {
  it('sends only the ids, and null for the default config', async () => {
    commands.launcherLaunch.mockResolvedValue(ok('launched'))
    const { play } = usePlay(() => 'g1')
    expect(await play()).toBe('launched')
    expect(commands.launcherLaunch).toHaveBeenCalledWith('g1', null)
    expect(await play('c2')).toBe('launched')
    expect(commands.launcherLaunch).toHaveBeenLastCalledWith('g1', 'c2')
  })

  it('treats a declined confirmation as no failure', async () => {
    commands.launcherLaunch.mockResolvedValue(ok('declined'))
    const { state, play } = usePlay(() => 'g1')
    expect(await play()).toBe('declined')
    expect(state.failure).toBeNull()
    expect(state.message).toBeNull()
    expect(state.busy).toBe(false)
  })

  it('keeps the failure with its code and details for the Locate flow', async () => {
    commands.launcherLaunch.mockResolvedValue(
      fail('launcher.target_missing', 'x', { launch_config_id: 'c1', game_id: 'g1' }),
    )
    const { state, play } = usePlay(() => 'g1')
    expect(await play()).toBe('failed')
    expect(state.failure?.code).toBe('launcher.target_missing')
    expect(state.failure?.detail('launch_config_id')).toBe('c1')
    expect(state.message).toContain('was not found')
  })

  it('starts one launch at a time', async () => {
    let answer!: (value: unknown) => void
    commands.launcherLaunch.mockReturnValue(
      new Promise((resolve) => {
        answer = resolve
      }),
    )
    const { state, play } = usePlay(() => 'g1')
    const first = play()
    expect(state.busy).toBe(true)
    expect(await play()).toBe('busy')
    expect(commands.launcherLaunch).toHaveBeenCalledTimes(1)
    answer(ok('launched'))
    expect(await first).toBe('launched')
    expect(state.busy).toBe(false)
  })

  it('clears the last failure on the next try and on dismiss', async () => {
    commands.launcherLaunch.mockResolvedValueOnce(fail('launcher.spawn_failed', 'Boom.'))
    const { state, play, dismiss } = usePlay(() => 'g1')
    await play()
    expect(state.message).toBe('The game could not be started. Boom.')
    dismiss()
    expect(state.message).toBeNull()
    await play()
    commands.launcherLaunch.mockResolvedValueOnce(ok('launched'))
    await play()
    await flushPromises()
    expect(state.failure).toBeNull()
  })

  it('turns a broken IPC bridge into a message', async () => {
    commands.launcherLaunch.mockRejectedValue(new Error('bridge gone'))
    const { state, play } = usePlay(() => 'g1')
    expect(await play()).toBe('failed')
    expect(state.message).toBe('The game could not be started. bridge gone')
  })
})

const error = (code: string, message = 'Core text.') => new IpcError({ code, message })

describe('playMessage', () => {
  it('has its own text for the codes the UI knows', () => {
    expect(playMessage(error('launcher.target_missing'))).toBe(
      "The game's program was not found. It may have been moved or deleted, or its drive is not connected.",
    )
    expect(playMessage(error('launcher.no_launch_config'))).toMatch(/no launch config yet/)
    expect(playMessage(error('game.not_found'))).toMatch(/no longer exists/)
    expect(playMessage(error('launch_config.not_found'))).toMatch(/no longer exists/)
  })

  it('adds the core message for the others', () => {
    for (const code of [
      'launcher.not_executable',
      'launcher.invalid_config',
      'launcher.working_directory_missing',
      'launcher.scheme_refused',
      'launcher.spawn_failed',
      'internal.database',
    ]) {
      expect(playMessage(error(code))).toBe('The game could not be started. Core text.')
    }
  })
})
