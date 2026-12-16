import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import { alerts, button, field, hasButton, text } from '../test/dom'
import { commands, fail, ok, resetCore } from '../test/core'
import { detail, launchConfig } from '../test/fixtures'

vi.mock('../bindings', () => import('../test/core'))

const MAIN = launchConfig({ id: 'c1', name: 'Main', is_default: true })
const STEAM = launchConfig({
  id: 'c2',
  name: 'Steam',
  kind: 'uri',
  target: 'steam://rungameid/1145360',
  launch_arguments: null,
  working_directory: null,
  is_default: false,
})

let app: Awaited<ReturnType<typeof mountApp>>
const input = (label: string, root?: ParentNode) => field(label, root).element as HTMLInputElement
const rowOf = (name: string) =>
  [...document.querySelectorAll('.rows > .row')].find((row) => row.textContent?.includes(name))!

beforeEach(async () => {
  resetCore()
  commands.gamesGet.mockResolvedValue(ok(detail({ launch_configs: [MAIN, STEAM] })))
  app = await mountApp('/games/g1')
})
afterEach(() => {
  app.wrapper.unmount()
  resetStores()
})

const fill = async (values: Record<string, string>) => {
  for (const [label, value] of Object.entries(values)) await field(label).setValue(value)
}
const add = async () => {
  await button('Add launch config').trigger('click')
  await flushPromises()
}
const edit = async (name: string) => {
  await button(`Edit launch config ${name}`).trigger('click')
  return app.wrapper.get('.row__edit').element
}
const save = async () => {
  await button('Save launch config').trigger('click')
  await flushPromises()
}

describe('launch configs: reading', () => {
  it('lists the configs and marks the default with text, not only with color', async () => {
    const main = rowOf('Main')
    expect(main.textContent).toContain('Default')
    expect(main.textContent).toContain('/games/Hades/Hades.exe')
    expect(main.textContent).toContain('Working directory')
    const steam = rowOf('Steam')
    expect(steam.textContent).not.toMatch(/\bDefault\b/)
    expect(steam.textContent).toContain('URI')
    expect(steam.textContent).toContain('steam://rungameid/1145360')
  })

  it('offers "Make default" on the configs that are not the default, and no Play button', async () => {
    expect(hasButton(/^Make default launch config Steam/)).toBe(true)
    expect(hasButton(/^Make default launch config Main/)).toBe(false)
    expect(hasButton(/Play/)).toBe(false)
    expect(text()).toContain('Play button arrives in a later version')
  })

  it('shows arguments when a config has them', async () => {
    commands.gamesGet.mockResolvedValue(
      ok(detail({ launch_configs: [launchConfig({ launch_arguments: '-windowed' })] })),
    )
    app.wrapper.unmount()
    app = await mountApp('/games/g1')
    expect(text()).toContain('Arguments: -windowed')
  })
})

describe('launch configs: set default and delete', () => {
  it('sets the default and shows the new one', async () => {
    commands.launchConfigsSetDefault.mockResolvedValue(ok({ ...STEAM, is_default: true }))
    commands.gamesGet.mockResolvedValue(
      ok(
        detail({
          launch_configs: [
            { ...STEAM, is_default: true },
            { ...MAIN, is_default: false },
          ],
        }),
      ),
    )
    await button(/^Make default launch config Steam/).trigger('click')
    await flushPromises()

    expect(commands.launchConfigsSetDefault).toHaveBeenCalledWith('c2')
    expect(rowOf('Steam').textContent).toMatch(/\bDefault\b/)
    expect(hasButton(/^Make default launch config Main/)).toBe(true)
    expect(hasButton(/^Make default launch config Steam/)).toBe(false)
  })

  it('shows why setting the default failed', async () => {
    commands.launchConfigsSetDefault.mockResolvedValue(
      fail('launch_config.not_found', 'Launch config not found'),
    )
    await button(/^Make default launch config Steam/).trigger('click')
    await flushPromises()
    expect(alerts()).toEqual(['This launch config no longer exists. It may have been deleted.'])
  })

  it('deletes a config', async () => {
    commands.launchConfigsDelete.mockResolvedValue(ok(null))
    commands.gamesGet.mockResolvedValue(ok(detail({ launch_configs: [MAIN] })))
    await button('Delete launch config Steam').trigger('click')
    await flushPromises()
    expect(commands.launchConfigsDelete).toHaveBeenCalledWith('c2')
    expect(text()).not.toContain('steam://rungameid')
  })

  it('shows a generic text with the message when deleting fails', async () => {
    commands.launchConfigsDelete.mockResolvedValue(fail('internal.database', 'Database error'))
    await button('Delete launch config Steam').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual(['The launch config could not be deleted. Database error'])
  })
})

describe('launch configs: adding', () => {
  it('adds a program with arguments and a working directory, and empties the form', async () => {
    commands.launchConfigsCreate.mockResolvedValue(ok(launchConfig({ id: 'c3' })))
    await fill({
      Name: 'Windowed',
      'Program path': '/games/Hades/Hades.exe',
      'Arguments (optional)': '-windowed',
      'Working directory (optional)': '/games/Hades',
    })
    await add()

    expect(commands.launchConfigsCreate).toHaveBeenCalledWith('g1', {
      name: 'Windowed',
      kind: 'executable',
      target: '/games/Hades/Hades.exe',
      launch_arguments: '-windowed',
      working_directory: '/games/Hades',
    })
    expect(input('Name').value).toBe('')
    expect(alerts()).toEqual([])
  })

  it('sends null for arguments and directory that are left empty', async () => {
    commands.launchConfigsCreate.mockResolvedValue(ok(launchConfig({ id: 'c3' })))
    await fill({ Name: 'Plain', 'Program path': '/games/x' })
    await add()
    expect(commands.launchConfigsCreate).toHaveBeenCalledWith(
      'g1',
      expect.objectContaining({ launch_arguments: null, working_directory: null }),
    )
  })

  it('adds a URI, and hides the fields that only a program uses', async () => {
    commands.launchConfigsCreate.mockResolvedValue(ok(STEAM))
    await field('Starts').setValue('uri')
    expect(app.wrapper.text()).not.toContain('Working directory (optional)')
    await fill({ Name: 'Steam', URI: 'steam://rungameid/1' })
    await add()
    expect(commands.launchConfigsCreate).toHaveBeenCalledWith('g1', {
      name: 'Steam',
      kind: 'uri',
      target: 'steam://rungameid/1',
      launch_arguments: null,
      working_directory: null,
    })
  })

  it('shows a validation error by the form and marks the field the core names', async () => {
    commands.launchConfigsCreate.mockResolvedValue(
      fail('validation.invalid', 'The path must be absolute', { field: 'target' }),
    )
    await fill({ Name: 'Bad', 'Program path': 'relative/path' })
    await add()

    expect(alerts()).toEqual(['The path must be absolute'])
    expect(field('Program path').attributes('aria-invalid')).toBe('true')
    expect(field('Name').attributes('aria-invalid')).toBe('false')
    expect(input('Name').value).toBe('Bad') // The user's input stays.
  })

  it('shows a generic text with the message for any other error', async () => {
    commands.launchConfigsCreate.mockResolvedValue(fail('internal.io', 'File system error'))
    await fill({ Name: 'X', 'Program path': '/x' })
    await add()
    expect(alerts()).toEqual(['The launch config could not be saved. File system error'])
  })
})

describe('launch configs: editing', () => {
  it('sends only the fields that changed', async () => {
    commands.launchConfigsUpdate.mockResolvedValue(ok({ ...MAIN, name: 'Renamed' }))
    const form = await edit('Main')
    expect(input('Name', form).value).toBe('Main')
    expect(input('Program path', form).value).toBe('/games/Hades/Hades.exe')
    await field('Name', form).setValue('Renamed')
    await save()
    expect(commands.launchConfigsUpdate).toHaveBeenCalledWith('c1', { name: 'Renamed' })
    expect(app.wrapper.find('.row__edit').exists()).toBe(false)
  })

  it('clears an optional field with an empty text', async () => {
    commands.launchConfigsUpdate.mockResolvedValue(ok({ ...MAIN, working_directory: null }))
    const form = await edit('Main')
    await field('Working directory (optional)', form).setValue('')
    await save()
    expect(commands.launchConfigsUpdate).toHaveBeenCalledWith('c1', { working_directory: '' })
  })

  it('clears arguments and directory when the kind changes to URI', async () => {
    commands.launchConfigsUpdate.mockResolvedValue(ok(STEAM))
    commands.gamesGet.mockResolvedValue(
      ok(detail({ launch_configs: [launchConfig({ launch_arguments: '-x' })] })),
    )
    app.wrapper.unmount()
    app = await mountApp('/games/g1')
    const form = await edit('Default')
    await field('Starts', form).setValue('uri')
    await field('URI', form).setValue('steam://rungameid/9')
    await save()
    expect(commands.launchConfigsUpdate).toHaveBeenCalledWith('c1', {
      kind: 'uri',
      target: 'steam://rungameid/9',
      launch_arguments: '',
      working_directory: '',
    })
  })

  it('shows the error inside the form and stays in it', async () => {
    commands.launchConfigsUpdate.mockResolvedValue(
      fail('validation.invalid', 'The name must have 1 to 100 characters', { field: 'name' }),
    )
    const form = await edit('Main')
    await field('Name', form).setValue(' ')
    await save()
    expect(alerts(form)).toEqual(['The name must have 1 to 100 characters'])
    expect(app.wrapper.find('.row__edit').exists()).toBe(true)
  })

  it('does not call the core when nothing changed, and cancels', async () => {
    await edit('Main')
    await save()
    expect(commands.launchConfigsUpdate).not.toHaveBeenCalled()
    expect(app.wrapper.find('.row__edit').exists()).toBe(false)

    await edit('Main')
    await button('Cancel').trigger('click')
    expect(app.wrapper.find('.row__edit').exists()).toBe(false)
  })
})
