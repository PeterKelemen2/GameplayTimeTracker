import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import { alerts, button, field, text } from '../test/dom'
import { commands, fail, ok, resetCore } from '../test/core'
import { detail, matcher } from '../test/fixtures'

vi.mock('../bindings', () => import('../test/core'))

let app: Awaited<ReturnType<typeof mountApp>>
const input = (label: string) => field(label).element as HTMLInputElement
const addMatcher = async () => {
  await button('Add matcher').trigger('click')
  await flushPromises()
}

beforeEach(async () => {
  resetCore()
  commands.gamesGet.mockResolvedValue(ok(detail({ matchers: [matcher()] })))
  app = await mountApp('/games/g1')
})
afterEach(() => {
  app.wrapper.unmount()
  resetStores()
})

describe('process matchers: reading', () => {
  it('lists each matcher with the name of its kind', async () => {
    commands.gamesGet.mockResolvedValue(
      ok(
        detail({
          matchers: [
            matcher({ id: 'm1', kind: 'exe_name', value: 'Hades.exe' }),
            matcher({ id: 'm2', kind: 'exe_path', value: '/games/Hades/Hades.exe' }),
            matcher({ id: 'm3', kind: 'cmdline_contains', value: 'Hades' }),
            matcher({ id: 'm4', kind: 'exe_folder', value: '/games/Hades' }),
          ],
        }),
      ),
    )
    app.wrapper.unmount()
    app = await mountApp('/games/g1')
    const content = text()
    for (const label of [
      'Program name',
      'Program path',
      'Program folder',
      'Command line contains',
    ]) {
      expect(content).toContain(label)
    }
    expect(content).toContain('Hades.exe')
    expect(content).toContain('/games/Hades/Hades.exe')
  })

  it('says that the most exact rule wins', () => {
    expect(text()).toContain('The most exact rule wins.')
  })

  it('says why a game has no folder matcher, and nothing when it has one', async () => {
    expect(text()).not.toContain('no Program folder matcher')
    for (const [reason, phrase] of [
      ['root', 'at the top of a drive'],
      ['home', 'directly in your home folder'],
      ['system', 'in a system folder'],
      ['program_files', 'directly in a Program Files folder'],
      ['shared_folder', 'Another game uses the same folder'],
      ['wrapper', 'starts through another program'],
      ['uri_launch', 'starts through a link that a launcher opens'],
    ] as const) {
      commands.gamesGet.mockResolvedValue(ok(detail({ no_folder_reason: reason })))
      app.wrapper.unmount()
      app = await mountApp('/games/g1')
      expect(text()).toContain(phrase)
    }
  })

  it('tells the user to add a matcher for a game that starts through a wrapper or a link', async () => {
    for (const reason of ['wrapper', 'uri_launch'] as const) {
      commands.gamesGet.mockResolvedValue(ok(detail({ matchers: [], no_folder_reason: reason })))
      app.wrapper.unmount()
      app = await mountApp('/games/g1')
      expect(text()).toContain("Add a matcher for the game's own program")
      expect(text()).toContain('This game has no process matcher, so GTT does not track it.')
    }
  })

  it('warns that a game with no matcher is not tracked', async () => {
    commands.gamesGet.mockResolvedValue(ok(detail({ matchers: [] })))
    app.wrapper.unmount()
    app = await mountApp('/games/g1')
    expect(text()).toContain('This game has no process matcher, so GTT does not track it.')
  })

  it('explains each kind in one line when it is chosen, and mentions Wine and Proton', async () => {
    expect(text()).toContain('Wine or Proton')
    const kind = field('Match by')
    await kind.setValue('exe_name')
    expect(text()).toContain("The program's file name equals the value.")
    await kind.setValue('exe_path')
    expect(text()).toContain("The program's full path equals the value.")
    await kind.setValue('exe_folder')
    expect(text()).toContain('The program is in this folder or in a folder below it.')
    await kind.setValue('cmdline_contains')
    expect(text()).toContain('The text appears in the command the program was started with.')
  })
})

describe('process matchers: adding', () => {
  it('adds a matcher of the chosen kind, empties the value and shows the new list', async () => {
    commands.processesCreate.mockResolvedValue(ok(matcher({ id: 'm2' })))
    commands.gamesGet.mockResolvedValue(
      ok(
        detail({
          matchers: [matcher(), matcher({ id: 'm2', kind: 'cmdline_contains', value: 'Hades' })],
        }),
      ),
    )
    await field('Match by').setValue('cmdline_contains')
    await field('Value').setValue('Hades')
    await addMatcher()

    expect(commands.processesCreate).toHaveBeenCalledWith('g1', {
      kind: 'cmdline_contains',
      value: 'Hades',
    })
    expect(input('Value').value).toBe('')
    expect(text()).toContain('Command line contains')
    expect(alerts()).toEqual([])
  })

  it('shows a validation error next to the form, keeps the value and marks the field', async () => {
    commands.processesCreate.mockResolvedValue(
      fail('validation.invalid', 'The command-line text must have at least 3 characters', {
        field: 'value',
      }),
    )
    await field('Match by').setValue('cmdline_contains')
    await field('Value').setValue('ab')
    await addMatcher()

    expect(alerts()).toEqual(['The command-line text must have at least 3 characters'])
    expect(input('Value').value).toBe('ab')
    expect(field('Value').attributes('aria-invalid')).toBe('true')
    expect(field('Match by').attributes('aria-invalid')).toBe('false')
  })

  it('clears the error when the next try works', async () => {
    commands.processesCreate.mockResolvedValueOnce(
      fail('validation.invalid', 'Enter a file name without a folder', { field: 'value' }),
    )
    await field('Value').setValue('a/b')
    await addMatcher()
    expect(alerts()).toHaveLength(1)

    commands.processesCreate.mockResolvedValue(ok(matcher({ id: 'm2' })))
    await field('Value').setValue('b.exe')
    await addMatcher()
    expect(alerts()).toEqual([])
  })

  it('explains matcher.conflict in its own words, not with the message of the core', async () => {
    commands.processesCreate.mockResolvedValue(fail('matcher.conflict', 'row exists', { id: 'm1' }))
    await field('Value').setValue('Hades.exe')
    await addMatcher()
    expect(alerts()).toEqual(['This game already has a process matcher with this kind and value.'])
  })

  it('says the game is gone for game.not_found', async () => {
    commands.processesCreate.mockResolvedValue(fail('game.not_found', 'Game not found'))
    await field('Value').setValue('x.exe')
    await addMatcher()
    expect(alerts()).toEqual(['This game no longer exists. It may have been deleted.'])
  })

  it('gives a generic text with the message for any other error', async () => {
    commands.processesCreate.mockResolvedValue(fail('internal.database', 'Database error'))
    await field('Value').setValue('x.exe')
    await addMatcher()
    expect(alerts()).toEqual(['The process matcher could not be saved. Database error'])
  })

  it('shows an example for the chosen kind as the placeholder', async () => {
    expect(field('Value').attributes('placeholder')).toBe('Game.exe')
    await field('Match by').setValue('exe_path')
    expect(field('Value').attributes('placeholder')).toBe('/home/me/Games/Game/Game.exe')
  })
})

describe('process matchers: editing and deleting', () => {
  it('edits a matcher and sends only what changed', async () => {
    commands.processesUpdate.mockResolvedValue(ok(matcher({ value: 'Hades64.exe' })))
    await button('Edit matcher Hades.exe').trigger('click')
    const row = app.wrapper.get('.row__edit').element
    expect((field('Value', row).element as HTMLInputElement).value).toBe('Hades.exe')
    await field('Value', row).setValue('Hades64.exe')
    await button('Save matcher').trigger('click')
    await flushPromises()

    expect(commands.processesUpdate).toHaveBeenCalledWith('m1', { value: 'Hades64.exe' })
    expect(app.wrapper.find('.row__edit').exists()).toBe(false)
  })

  it('sends the kind when only the kind changed', async () => {
    commands.processesUpdate.mockResolvedValue(ok(matcher({ kind: 'cmdline_contains' })))
    await button('Edit matcher Hades.exe').trigger('click')
    const row = app.wrapper.get('.row__edit').element
    await field('Match by', row).setValue('cmdline_contains')
    await button('Save matcher').trigger('click')
    await flushPromises()
    expect(commands.processesUpdate).toHaveBeenCalledWith('m1', { kind: 'cmdline_contains' })
  })

  it('shows the error of an edit inside the edit form and stays there', async () => {
    commands.processesUpdate.mockResolvedValue(
      fail('validation.invalid', 'The path must be absolute', { field: 'value' }),
    )
    await button('Edit matcher Hades.exe').trigger('click')
    const row = app.wrapper.get('.row__edit').element
    await field('Match by', row).setValue('exe_path')
    await button('Save matcher').trigger('click')
    await flushPromises()
    expect(alerts(row)).toEqual(['The path must be absolute'])
    expect(app.wrapper.find('.row__edit').exists()).toBe(true)
  })

  it('does not call the core when nothing changed, and cancels', async () => {
    await button('Edit matcher Hades.exe').trigger('click')
    await button('Save matcher').trigger('click')
    await flushPromises()
    expect(commands.processesUpdate).not.toHaveBeenCalled()
    expect(app.wrapper.find('.row__edit').exists()).toBe(false)

    await button('Edit matcher Hades.exe').trigger('click')
    await button('Cancel').trigger('click')
    expect(app.wrapper.find('.row__edit').exists()).toBe(false)
  })

  it('deletes a matcher and shows the list without it', async () => {
    commands.processesDelete.mockResolvedValue(ok(null))
    commands.gamesGet.mockResolvedValue(ok(detail({ matchers: [] })))
    await button('Delete matcher Hades.exe').trigger('click')
    await flushPromises()
    expect(commands.processesDelete).toHaveBeenCalledWith('m1')
    expect(text()).toContain('This game has no process matcher')
  })

  it('shows why a matcher could not be deleted', async () => {
    commands.processesDelete.mockResolvedValue(
      fail('matcher.not_found', 'Process matcher not found'),
    )
    await button('Delete matcher Hades.exe').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual(['This process matcher no longer exists. It may have been deleted.'])
  })
})
