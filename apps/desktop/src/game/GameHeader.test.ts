import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import { alerts, button, field, hasButton, text } from '../test/dom'
import { commands, emit, fail, ok, resetCore } from '../test/core'
import { detail, runningSession } from '../test/fixtures'

vi.mock('../bindings', () => import('../test/core'))
vi.mock('@tauri-apps/api/core', () => ({
  convertFileSrc: (path: string) => `asset://localhost/${path}`,
}))

let app: Awaited<ReturnType<typeof mountApp>>
beforeEach(async () => {
  resetCore()
  commands.gamesGet.mockResolvedValue(ok(detail({ name: 'Hades' })))
  app = await mountApp('/games/g1')
})
afterEach(() => {
  app.wrapper.unmount()
  resetStores()
})

const startRename = async () => {
  await button('Rename game').trigger('click')
  await flushPromises()
}

describe('renaming', () => {
  it('turns the name into a field with the name in it, focused', async () => {
    await startRename()
    const input = field('Game name')
    expect((input.element as HTMLInputElement).value).toBe('Hades')
    expect(document.activeElement).toBe(input.element)
    expect(hasButton('Rename game')).toBe(false)
  })

  it('saves the new name, shows it, and puts the focus back on the rename button', async () => {
    await startRename()
    commands.gamesUpdate.mockResolvedValue(ok(detail({ name: 'Hades II' })))
    commands.gamesGet.mockResolvedValue(ok(detail({ name: 'Hades II' })))
    await field('Game name').setValue('Hades II')
    await button('Save').trigger('click')
    await flushPromises()

    expect(commands.gamesUpdate).toHaveBeenCalledWith('g1', { name: 'Hades II' })
    expect(text()).toContain('Hades II')
    expect(hasButton('Save')).toBe(false)
    expect(document.activeElement).toBe(button('Rename game').element)
  })

  it('saves with Enter', async () => {
    await startRename()
    commands.gamesUpdate.mockResolvedValue(ok(detail({ name: 'Zelda' })))
    await field('Game name').setValue('Zelda')
    await app.wrapper.get('form.rename').trigger('submit')
    await flushPromises()
    expect(commands.gamesUpdate).toHaveBeenCalledWith('g1', { name: 'Zelda' })
  })

  it('shows a validation error next to the field, and stays in edit mode', async () => {
    await startRename()
    commands.gamesUpdate.mockResolvedValue(
      fail('validation.invalid', 'The name must have 1 to 200 characters', { field: 'name' }),
    )
    await field('Game name').setValue('   ')
    await button('Save').trigger('click')
    await flushPromises()

    expect(alerts()).toEqual(['The name must have 1 to 200 characters'])
    expect(field('Game name').attributes('aria-invalid')).toBe('true')
    expect(field('Game name').attributes('aria-describedby')).toBe(
      app.wrapper.get('[role="alert"]').attributes('id'),
    )
    expect(hasButton('Save')).toBe(true)
  })

  it('says the game is gone for game.not_found', async () => {
    await startRename()
    commands.gamesUpdate.mockResolvedValue(fail('game.not_found', 'Game not found'))
    await field('Game name').setValue('X')
    await button('Save').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual(['This game no longer exists. It may have been deleted.'])
  })

  it('shows a generic text with the message for any other error', async () => {
    await startRename()
    commands.gamesUpdate.mockResolvedValue(fail('internal.database', 'Database error'))
    await field('Game name').setValue('X')
    await button('Save').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual(['The game could not be renamed. Database error'])
  })

  it('does not call the core when the name did not change', async () => {
    await startRename()
    await button('Save').trigger('click')
    await flushPromises()
    expect(commands.gamesUpdate).not.toHaveBeenCalled()
    expect(hasButton('Save')).toBe(false)
  })

  it('cancels with the button and with Escape, without calling the core', async () => {
    await startRename()
    await field('Game name').setValue('Changed')
    await button('Cancel').trigger('click')
    await flushPromises()
    expect(text()).toContain('Hades')
    expect(commands.gamesUpdate).not.toHaveBeenCalled()

    await startRename()
    expect((field('Game name').element as HTMLInputElement).value).toBe('Hades') // The draft starts again.
    await field('Game name').trigger('keydown', { key: 'Escape' })
    await flushPromises()
    expect(hasButton('Save')).toBe(false)
    expect(commands.gamesUpdate).not.toHaveBeenCalled()
  })
})

describe('deleting', () => {
  it('asks first, and does not call the core until the user confirms', async () => {
    await button('Delete game').trigger('click')
    await flushPromises()
    expect(text()).toContain('Delete “Hades”?')
    expect(commands.gamesDelete).not.toHaveBeenCalled()
    expect(document.activeElement).toBe(button('Cancel').element) // The safe choice has the focus.
    expect(hasButton('Delete game')).toBe(false)
  })

  it('goes back to asking nothing when the user cancels', async () => {
    await button('Delete game').trigger('click')
    await button('Cancel').trigger('click')
    expect(hasButton('Confirm delete')).toBe(false)
    expect(hasButton('Delete game')).toBe(true)
    expect(commands.gamesDelete).not.toHaveBeenCalled()
  })

  it('deletes after the confirm and shows the library', async () => {
    commands.gamesDelete.mockResolvedValue(ok(null))
    await button('Delete game').trigger('click')
    await button('Confirm delete').trigger('click')
    await flushPromises()

    expect(commands.gamesDelete).toHaveBeenCalledWith('g1')
    expect(app.router.route.name).toBe('library')
    expect(text()).toContain('Library')
    expect(text()).not.toContain('Delete game')
  })

  it('shows the error and stays when the core refuses', async () => {
    commands.gamesDelete.mockResolvedValue(fail('internal.database', 'Database error'))
    await button('Delete game').trigger('click')
    await button('Confirm delete').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual(['The game could not be deleted. Database error'])
    expect(app.router.route.name).toBe('game')
  })

  it('leaves the page when the game is already gone', async () => {
    commands.gamesDelete.mockResolvedValue(fail('game.not_found', 'Game not found'))
    await button('Delete game').trigger('click')
    await button('Confirm delete').trigger('click')
    await flushPromises()
    expect(app.router.route.name).toBe('library')
  })
})

describe('playing', () => {
  it('starts the default config and shows nothing when it launched', async () => {
    commands.launcherLaunch.mockResolvedValue(ok('launched'))
    await button('Play').trigger('click')
    await flushPromises()
    expect(commands.launcherLaunch).toHaveBeenCalledWith('g1', null)
    expect(alerts()).toEqual([])
  })

  it('shows nothing when the user declines the confirmation', async () => {
    commands.launcherLaunch.mockResolvedValue(ok('declined'))
    await button('Play').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual([])
    expect(button('Play').attributes('disabled')).toBeUndefined()
  })

  it('is disabled while the launch waits for the core', async () => {
    let answer!: (value: unknown) => void
    commands.launcherLaunch.mockReturnValue(
      new Promise((resolve) => {
        answer = resolve
      }),
    )
    await button('Play').trigger('click')
    expect(button('Play').attributes('disabled')).toBeDefined()
    await button('Play').trigger('click')
    expect(commands.launcherLaunch).toHaveBeenCalledTimes(1)
    answer(ok('launched'))
    await flushPromises()
    expect(button('Play').attributes('disabled')).toBeUndefined()
  })

  it('says when the program is missing, next to the button', async () => {
    commands.launcherLaunch.mockResolvedValue(
      fail('launcher.target_missing', 'x', { launch_config_id: 'c1', game_id: 'g1' }),
    )
    await button('Play').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual([
      "The game's program was not found. It may have been moved or deleted, or its drive is not connected.",
    ])
    expect(button('Play').attributes('aria-describedby')).toBe(
      app.wrapper.get('[role="alert"]').attributes('id'),
    )
  })

  it('says what works instead when a Windows .exe cannot start on Linux', async () => {
    commands.launcherLaunch.mockResolvedValue(
      fail('launcher.not_executable', "The game's program is not executable.", {
        launch_config_id: 'c1',
        game_id: 'g1',
        windows_exe: true,
      }),
    )
    await button('Play').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual([
      "GTT cannot start a Windows program on Linux. Add the game through its launcher's link (Steam, Heroic, Lutris and others) or through the .desktop shortcut that Wine made for it.",
    ])
  })

  it('shows the core message for not_executable without the Windows .exe flag', async () => {
    commands.launcherLaunch.mockResolvedValue(
      fail('launcher.not_executable', "The game's target is not a file.", {
        launch_config_id: 'c1',
        game_id: 'g1',
      }),
    )
    await button('Play').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual(["The game could not be started. The game's target is not a file."])
  })

  it('shows the core message for other launch failures, and clears it on the next try', async () => {
    commands.launcherLaunch.mockResolvedValue(
      fail('launcher.scheme_refused', 'GTT never opens ms-msdt: links.'),
    )
    await button('Play').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual(['The game could not be started. GTT never opens ms-msdt: links.'])

    commands.launcherLaunch.mockResolvedValue(ok('launched'))
    await button('Play').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual([])
  })

  it('says Running and does not start a second copy while the game runs', async () => {
    app.wrapper.unmount()
    resetStores()
    resetCore()
    commands.gamesGet.mockResolvedValue(ok(detail({ name: 'Hades' })))
    commands.sessionsActive.mockResolvedValue(ok([runningSession()]))
    app = await mountApp('/games/g1')
    expect(hasButton('Play')).toBe(false)
    expect(button('Running').attributes('disabled')).toBeDefined()
  })
})

describe('icon', () => {
  it('shows the initial without an icon, and the icon after the core wrote one', async () => {
    expect(app.wrapper.get('.header__icon').text()).toBe('H')
    commands.gamesGet.mockResolvedValue(
      ok(detail({ name: 'Hades', icon_file: '/images/g1/icon.0123abcd.png' })),
    )
    emit('assets-changed', { game_id: 'g1' })
    await flushPromises()
    expect(app.wrapper.get('.header__icon img').attributes('src')).toBe(
      'asset://localhost//images/g1/icon.0123abcd.png',
    )
  })

  it('ignores image changes of other games', async () => {
    commands.gamesGet.mockClear()
    emit('assets-changed', { game_id: 'g2' })
    await flushPromises()
    expect(commands.gamesGet).not.toHaveBeenCalled()
  })
})
