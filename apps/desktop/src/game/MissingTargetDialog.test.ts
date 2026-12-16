import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import { alerts, button, field, hasButton, text } from '../test/dom'
import { commands, fail, ok, resetCore } from '../test/core'
import { detail, launchConfig } from '../test/fixtures'

vi.mock('../bindings', () => import('../test/core'))

const missing = () =>
  fail('launcher.target_missing', 'x', { launch_config_id: 'c1', game_id: 'g1' })

const dialog = (): HTMLElement | null => document.body.querySelector('[role="dialog"]')
const isOpen = () => dialog() !== null
const focused = () => document.activeElement

/** What `launcher_locate_via_picker` returns after a pick. */
const located = (target: string, suggestions: unknown[] = []) =>
  ok({ config: launchConfig({ target }), suggestions })

const nameSuggestion = {
  matcher_id: 'm1',
  kind: 'exe_name',
  old_value: 'Hades.exe',
  new_value: 'Hades2.exe',
}
const folderSuggestion = {
  matcher_id: 'm2',
  kind: 'exe_folder',
  old_value: '/games/Hades',
  new_value: '/games/Hades II',
}

let app: Awaited<ReturnType<typeof mountApp>>
beforeEach(async () => {
  resetCore()
  commands.gamesGet.mockResolvedValue(ok(detail({ name: 'Hades' })))
  commands.launcherLaunch.mockResolvedValue(missing())
  app = await mountApp('/games/g1')
})
afterEach(() => {
  app.wrapper.unmount()
  resetStores()
})

const play = async () => {
  await button('Play').trigger('click')
  await flushPromises()
}
const locate = async () => {
  await button('Locate…').trigger('click')
  await flushPromises()
}

describe('opening', () => {
  it('opens a modal dialog when Play fails with launcher.target_missing', async () => {
    expect(isOpen()).toBe(false)
    await play()

    const box = dialog()
    expect(box).not.toBeNull()
    expect(box?.getAttribute('aria-modal')).toBe('true')
    const title = document.getElementById(box?.getAttribute('aria-labelledby') ?? '')
    expect(title?.textContent).toBe('Program not found')
    expect(title?.tagName).toBe('H2')
    expect(hasButton('Locate…')).toBe(true)
    expect(hasButton('Cancel')).toBe(true)
  })

  it('shows the stored target as plain text in the body, never in the heading', async () => {
    await play()
    const box = dialog() as HTMLElement
    const title = document.getElementById(box.getAttribute('aria-labelledby') ?? '')
    const body = document.getElementById(box.getAttribute('aria-describedby') ?? '')
    expect(title?.textContent).not.toContain('/games/Hades')
    expect(body?.textContent).toContain('/games/Hades/Hades.exe')
    expect(body?.textContent).toContain('cannot find the program')
  })

  it('shows a stored target that looks like markup as text', async () => {
    const target = '/games/<img src=x onerror=alert(1)>/<b>Hades</b>.exe'
    commands.gamesGet.mockResolvedValue(ok(detail({ launch_configs: [launchConfig({ target })] })))
    app.wrapper.unmount()
    app = await mountApp('/games/g1')
    await play()
    const box = dialog() as HTMLElement
    expect(box.textContent).toContain(target)
    expect(box.querySelector('img, b')).toBeNull()
  })

  it('moves the focus into the dialog', async () => {
    await play()
    expect(dialog()?.contains(focused())).toBe(true)
    expect(focused()).toBe(button('Locate…').element)
  })

  it('does not open for other failures, and still says what went wrong next to the button', async () => {
    commands.launcherLaunch.mockResolvedValue(fail('launcher.scheme_refused', 'No.'))
    await play()
    expect(isOpen()).toBe(false)
    expect(alerts()).toEqual(['The game could not be started. No.'])
  })

  it('does not open when the failure does not name a launch config', async () => {
    commands.launcherLaunch.mockResolvedValue(fail('launcher.target_missing', 'x'))
    await play()
    expect(isOpen()).toBe(false)
    expect(alerts()[0]).toContain('was not found')
  })

  it('does not open when the game was declined or launched', async () => {
    commands.launcherLaunch.mockResolvedValue(ok('launched'))
    await play()
    expect(isOpen()).toBe(false)
  })
})

describe('Locate…', () => {
  it('asks the core to open the picker for the launch config, and passes no path', async () => {
    commands.launcherLocateViaPicker.mockResolvedValue(ok(null))
    await play()
    await locate()
    expect(commands.launcherLocateViaPicker).toHaveBeenCalledTimes(1)
    expect(commands.launcherLocateViaPicker.mock.calls[0]).toEqual(['c1'])
  })

  it('stays open and quiet when the user cancels the picker', async () => {
    commands.launcherLocateViaPicker.mockResolvedValue(ok(null))
    await play()
    await locate()
    expect(isOpen()).toBe(true)
    expect(hasButton('Locate…')).toBe(true)
    expect(button('Locate…').attributes('disabled')).toBeUndefined()
    expect(text(dialog() as HTMLElement)).toContain('Program not found')
    // Only the message on the page remains: the dialog shows no alert of its own.
    expect(dialog()?.querySelector('[role="alert"]')).toBeNull()
    // The user can try again.
    commands.launcherLocateViaPicker.mockResolvedValue(located('/games/Hades2/Hades.exe'))
    await locate()
    expect(text(dialog() as HTMLElement)).toContain('Program located')
  })

  it('is disabled while the picker is open', async () => {
    let answer!: (value: unknown) => void
    commands.launcherLocateViaPicker.mockReturnValue(
      new Promise((resolve) => {
        answer = resolve
      }),
    )
    await play()
    await button('Locate…').trigger('click')
    expect(button('Locate…').attributes('disabled')).toBeDefined()
    expect(button('Cancel').attributes('disabled')).toBeDefined()
    await button('Locate…').trigger('click')
    expect(commands.launcherLocateViaPicker).toHaveBeenCalledTimes(1)

    // Escape does not close the dialog while the picker is open over it.
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))
    await flushPromises()
    expect(isOpen()).toBe(true)

    answer(ok(null))
    await flushPromises()
    expect(button('Locate…').attributes('disabled')).toBeUndefined()
  })

  it('shows the reason inside the dialog when the core refuses the file', async () => {
    commands.launcherLocateViaPicker.mockResolvedValue(
      fail('validation.invalid', 'The file is not executable and does not end in .exe', {
        field: 'path',
      }),
    )
    await play()
    await locate()
    expect(isOpen()).toBe(true)
    expect(dialog()?.querySelector('[role="alert"]')?.textContent?.trim()).toBe(
      'The file is not executable and does not end in .exe',
    )
    expect(hasButton('Locate…')).toBe(true)

    commands.launcherLocateViaPicker.mockResolvedValue(
      fail('game.conflict', '"Other" already starts this file'),
    )
    await locate()
    expect(dialog()?.querySelector('[role="alert"]')?.textContent?.trim()).toBe(
      'The program could not be located. "Other" already starts this file',
    )

    commands.launcherLocateViaPicker.mockResolvedValue(
      fail('launch_config.not_found', 'Launch config not found'),
    )
    await locate()
    expect(dialog()?.querySelector('[role="alert"]')?.textContent).toContain('no longer exists')
  })

  it('turns a broken IPC bridge into a message', async () => {
    commands.launcherLocateViaPicker.mockRejectedValue(new Error('bridge gone'))
    await play()
    await locate()
    expect(dialog()?.querySelector('[role="alert"]')?.textContent?.trim()).toBe(
      'The program could not be located. bridge gone',
    )
  })

  it('says the program is located, and loads the game again, when the user picked a file', async () => {
    await play()
    commands.launcherLocateViaPicker.mockResolvedValue(located('/games/Hades II/Hades.exe'))
    commands.gamesGet.mockClear()
    await locate()

    const box = dialog() as HTMLElement
    expect(box.querySelector('h2')?.textContent).toBe('Program located')
    expect(text(box)).toContain('GTT now starts /games/Hades II/Hades.exe.')
    expect(box.querySelector('input[type="checkbox"]')).toBeNull()
    expect(commands.gamesGet).toHaveBeenCalled()
    expect(hasButton('Play now')).toBe(true)
    expect(hasButton('Update matchers')).toBe(false)
    expect(dialog()?.contains(focused())).toBe(true)
    expect(focused()).toBe(button('Play now').element)
    // The message on the page about the missing program is out of date now.
    expect(alerts()).toEqual([])
  })
})

/** Plays up to the program being located, with these suggestions. */
const pick = async (suggestions: unknown[]) => {
  await play()
  commands.launcherLocateViaPicker.mockResolvedValue(
    located('/games/Hades II/Hades2.exe', suggestions),
  )
  await locate()
}

describe('matcher suggestions', () => {
  it('offers each one as a checkbox that is checked, with the old and the new value', async () => {
    await pick([nameSuggestion, folderSuggestion])
    const name = field('Update the program name matcher from Hades.exe to Hades2.exe')
    const folder = field('Update the program folder matcher from /games/Hades to /games/Hades II')
    expect((name.element as HTMLInputElement).checked).toBe(true)
    expect((folder.element as HTMLInputElement).checked).toBe(true)
    expect(name.attributes('type')).toBe('checkbox')
    expect(focused()).toBe(button('Update matchers').element)
    // Nothing is applied before the user agrees.
    expect(commands.processesUpdate).not.toHaveBeenCalled()
  })

  it('applies the checked ones through processes_update, loads the game again and offers Play now', async () => {
    await pick([nameSuggestion, folderSuggestion])
    commands.processesUpdate.mockResolvedValue(ok({}))
    commands.gamesGet.mockClear()
    await field('Update the program folder matcher from /games/Hades to /games/Hades II').setValue(
      false,
    )
    await button('Update matchers').trigger('click')
    await flushPromises()

    expect(commands.processesUpdate).toHaveBeenCalledTimes(1)
    expect(commands.processesUpdate).toHaveBeenCalledWith('m1', { value: 'Hades2.exe' })
    expect(commands.gamesGet).toHaveBeenCalled()
    const box = dialog() as HTMLElement
    expect(box.querySelector('input[type="checkbox"]')).toBeNull()
    expect(text(box)).toContain('Matchers updated.')
    expect(hasButton('Update matchers')).toBe(false)
    expect(hasButton('Play now')).toBe(true)
    expect(focused()).toBe(button('Play now').element)
  })

  it('applies them all when all are checked', async () => {
    await pick([nameSuggestion, folderSuggestion])
    commands.processesUpdate.mockResolvedValue(ok({}))
    await button('Update matchers').trigger('click')
    await flushPromises()
    expect(commands.processesUpdate.mock.calls).toEqual([
      ['m1', { value: 'Hades2.exe' }],
      ['m2', { value: '/games/Hades II' }],
    ])
  })

  it('cannot update with nothing checked, and Play now does not touch the matchers', async () => {
    await pick([nameSuggestion])
    await field('Update the program name matcher from Hades.exe to Hades2.exe').setValue(false)
    expect(button('Update matchers').attributes('disabled')).toBeDefined()
    commands.launcherLaunch.mockResolvedValue(ok('launched'))
    await button('Play now').trigger('click')
    await flushPromises()
    expect(commands.processesUpdate).not.toHaveBeenCalled()
  })

  it('shows what failed inside the dialog, keeps it listed, and drops what worked', async () => {
    await pick([nameSuggestion, folderSuggestion])
    commands.processesUpdate.mockImplementation(async (id: unknown) =>
      id === 'm1' ? ok({}) : fail('matcher.conflict', 'The game already has this matcher'),
    )
    await button('Update matchers').trigger('click')
    await flushPromises()

    const box = dialog() as HTMLElement
    expect(alerts(box)).toEqual([
      'This game already has a process matcher with this kind and value.',
    ])
    expect(() => field('Update the program name matcher from Hades.exe to Hades2.exe')).toThrow(
      /Expected one label/,
    )
    const folder = field('Update the program folder matcher from /games/Hades to /games/Hades II')
    expect((folder.element as HTMLInputElement).checked).toBe(true)
    expect(hasButton('Update matchers')).toBe(true)

    // The user tries again, and it works this time.
    commands.processesUpdate.mockResolvedValue(ok({}))
    await button('Update matchers').trigger('click')
    await flushPromises()
    expect(alerts(box)).toEqual([])
    expect(text(box)).toContain('Matchers updated.')
  })

  it('shows the core message when the new value is refused', async () => {
    await pick([nameSuggestion])
    commands.processesUpdate.mockResolvedValue(
      fail('validation.invalid', 'The executable name must have 1 to 260 characters', {
        field: 'value',
      }),
    )
    await button('Update matchers').trigger('click')
    await flushPromises()
    expect(alerts(dialog() as HTMLElement)).toEqual([
      'The executable name must have 1 to 260 characters',
    ])
  })

  it('shows markup in a value as text', async () => {
    await pick([{ ...nameSuggestion, new_value: '<img src=x onerror=alert(1)>.exe' }])
    const box = dialog() as HTMLElement
    expect(box.textContent).toContain('<img src=x onerror=alert(1)>.exe')
    expect(box.querySelector('img')).toBeNull()
  })
})

describe('Play now', () => {
  it('starts the located launch config, closes the dialog and puts the focus on Play', async () => {
    await play()
    commands.launcherLocateViaPicker.mockResolvedValue(located('/games/Hades2/Hades.exe'))
    await locate()
    commands.launcherLaunch.mockClear()
    commands.launcherLaunch.mockResolvedValue(ok('launched'))
    await button('Play now').trigger('click')
    await flushPromises()

    expect(commands.launcherLaunch).toHaveBeenCalledWith('g1', 'c1')
    expect(isOpen()).toBe(false)
    expect(focused()).toBe(button('Play').element)
  })

  it('opens the dialog again when the program is still missing', async () => {
    await play()
    commands.launcherLocateViaPicker.mockResolvedValue(located('/games/Hades2/Hades.exe'))
    await locate()
    // The launcher fails again (a drive that went away in between).
    await button('Play now').trigger('click')
    await flushPromises()
    expect(isOpen()).toBe(true)
    expect(text(dialog() as HTMLElement)).toContain('Program not found')
    expect(focused()).toBe(button('Locate…').element)
  })
})

describe('closing', () => {
  it('closes with Cancel and puts the focus back on the Play button', async () => {
    await play()
    await button('Cancel').trigger('click')
    await flushPromises()
    expect(isOpen()).toBe(false)
    expect(focused()).toBe(button('Play').element)
    expect(commands.launcherLocateViaPicker).not.toHaveBeenCalled()
    // The message about the missing program stays next to the button.
    expect(alerts()[0]).toContain('was not found')
  })

  it('closes with Escape and puts the focus back on the Play button', async () => {
    await play()
    await button('Locate…').trigger('keydown', { key: 'Escape' })
    await flushPromises()
    expect(isOpen()).toBe(false)
    expect(focused()).toBe(button('Play').element)
  })

  it('closes with Escape when the focus is not in the dialog', async () => {
    await play()
    ;(document.activeElement as HTMLElement).blur()
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))
    await flushPromises()
    expect(isOpen()).toBe(false)
    expect(focused()).toBe(button('Play').element)
  })

  it('closes with Escape after the program was located, and keeps what was done', async () => {
    await play()
    commands.launcherLocateViaPicker.mockResolvedValue(located('/games/Hades2/Hades.exe'))
    await locate()
    await button('Close').trigger('keydown', { key: 'Escape' })
    await flushPromises()
    expect(isOpen()).toBe(false)
    expect(focused()).toBe(button('Play').element)
    expect(commands.launcherLaunch).toHaveBeenCalledTimes(1)
  })

  it('keeps the focus in the dialog when Tab goes past either end', async () => {
    await play()
    const first = button('Locate…').element
    const last = button('Cancel').element
    ;(last as HTMLElement).focus()
    await button('Cancel').trigger('keydown', { key: 'Tab' })
    expect(focused()).toBe(first)
    await button('Locate…').trigger('keydown', { key: 'Tab', shiftKey: true })
    expect(focused()).toBe(last)

    // From outside, it comes back in.
    ;(last as HTMLElement).blur()
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', cancelable: true }))
    expect(dialog()?.contains(focused())).toBe(true)
  })
})
