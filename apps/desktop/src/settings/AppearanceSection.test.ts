import { LIGHT_THEME } from '@gtt/ui/theme'
import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import { commands, DARK_ID, emit, fail, LIGHT_ID, ok, resetCore, systemDark } from '../test/core'
import { alerts, button, field, hasButton, text } from '../test/dom'
import { setThemePreview, startTheme } from '../theme'
import { CUSTOM_ID, customSummary, OTHER_ID, profileOf, themeList } from './theme/fixtures'

vi.mock('../bindings', () => import('../test/core'))

const root = document.documentElement

let app: Awaited<ReturnType<typeof mountApp>>
let stopTheme: () => void

/** A promise that the test settles by hand. */
function deferred<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((r) => (resolve = r))
  return { promise, resolve }
}

/** `themes_active` when `id` is pinned. */
function pinned(id: string, name: string) {
  return {
    ...systemDark(),
    mode: 'pinned' as const,
    selected_id: id,
    resolved_id: id,
    name,
  }
}

async function open(): Promise<void> {
  app = await mountApp('/settings')
  stopTheme = startTheme()
  await flushPromises()
}

/** The list item of the theme with this name. */
function rowOf(name: string): HTMLElement {
  const input = field(name).element
  const row = input.closest('li')
  if (!row) throw new Error(`no row for ${name}`)
  return row
}

const radioOf = (name: string) => field(name).element as HTMLInputElement

/** The names of the buttons in a row. */
function actionsOf(name: string): string[] {
  return [...rowOf(name).querySelectorAll('button')].map((b) =>
    (b.textContent ?? '').replace(/\s+/g, ' ').trim(),
  )
}

/** The Save button of the open rename form (the page has another Save button, for the SteamGridDB key). */
const saveRename = () => button('Save', document.body.querySelector('.theme form') ?? document.body)

async function choose(name: string): Promise<void> {
  await field(name).trigger('click')
  await flushPromises()
}

beforeEach(() => {
  resetCore()
  root.removeAttribute('style')
  commands.themesList.mockResolvedValue(ok(themeList(customSummary())))
  commands.themesGet.mockResolvedValue(ok(profileOf(customSummary())))
  commands.themesSetActive.mockResolvedValue(ok(null))
})
afterEach(() => {
  app.wrapper.unmount()
  stopTheme()
  setThemePreview(null)
  resetStores()
  vi.restoreAllMocks()
})

describe('the theme picker', () => {
  it('lists System, the built-in themes marked as such, and the custom themes', async () => {
    await open()
    const names = [...document.querySelectorAll('.theme__name, .picker__name')].map(
      (e) => e.textContent,
    )
    expect(names).toEqual(['System', 'Dark', 'Light', 'Night'])
    expect(rowOf('Dark').textContent).toContain('Built-in')
    expect(rowOf('Light').textContent).toContain('Built-in')
    expect(rowOf('Night').textContent).not.toContain('Built-in')
    expect(commands.themesList).toHaveBeenCalled()
  })

  it('shows System as the current choice, and which theme it shows now', async () => {
    await open()
    expect(radioOf('System').checked).toBe(true)
    expect(radioOf('Dark').checked).toBe(false)
    expect(radioOf('Night').checked).toBe(false)
    expect(text()).toContain("Follows your system's light or dark setting.")
    expect(text()).toContain('Showing “Dark” now.')
  })

  it('shows the pinned theme as the current choice', async () => {
    commands.themesActive.mockResolvedValue(ok(pinned(CUSTOM_ID, 'Night')))
    await open()
    expect(radioOf('System').checked).toBe(false)
    expect(radioOf('Night').checked).toBe(true)
    expect(rowOf('Night').textContent).toContain('In use')
    expect(text()).not.toContain('Showing “')
  })

  it('has one radio group, so the arrow keys move through it', async () => {
    await open()
    const names = new Set(
      [...document.querySelectorAll<HTMLInputElement>('fieldset input[type="radio"]')].map(
        (r) => r.name,
      ),
    )
    expect(names.size).toBe(1)
    expect(document.querySelector('fieldset legend')?.textContent).toBe('Theme')
  })

  it('pins a theme through the core, and shows the new choice', async () => {
    await open()
    commands.themesActive.mockResolvedValue(ok(pinned(LIGHT_ID, 'Light')))
    await choose('Light')
    expect(commands.themesSetActive).toHaveBeenCalledTimes(1)
    expect(commands.themesSetActive).toHaveBeenCalledWith(LIGHT_ID)
    expect(radioOf('Light').checked).toBe(true)
    expect(radioOf('System').checked).toBe(false)
    expect(alerts()).toEqual([])
  })

  it('returns to System mode with the System entry: it sets the active theme to null', async () => {
    commands.themesActive.mockResolvedValue(ok(pinned(CUSTOM_ID, 'Night')))
    await open()
    commands.themesActive.mockResolvedValue(ok(systemDark()))
    await choose('System')
    expect(commands.themesSetActive).toHaveBeenCalledTimes(1)
    expect(commands.themesSetActive).toHaveBeenCalledWith(null)
    expect(radioOf('System').checked).toBe(true)
    expect(radioOf('Night').checked).toBe(false)
  })

  it('does not call the core for the choice that is already made', async () => {
    await open()
    await choose('System')
    expect(commands.themesSetActive).not.toHaveBeenCalled()
  })

  it('shows a refused choice inline, and the radio goes back to what is true', async () => {
    commands.themesSetActive.mockResolvedValue(fail('theme.not_found', 'There is no such theme'))
    await open()
    await choose('Night')
    expect(alerts()).toEqual(['This theme no longer exists. It may have been deleted.'])
    expect(radioOf('Night').checked).toBe(false)
    expect(radioOf('System').checked).toBe(true)
  })

  it('shows a refused System choice inline', async () => {
    commands.themesActive.mockResolvedValue(ok(pinned(CUSTOM_ID, 'Night')))
    commands.themesSetActive.mockResolvedValue(fail('internal.database', 'Database error'))
    await open()
    await choose('System')
    expect(alerts()).toEqual(['The theme could not be changed. Database error'])
    expect(radioOf('System').checked).toBe(false)
    expect(radioOf('Night').checked).toBe(true)
  })

  it('loads again when the core says the theme changed', async () => {
    await open()
    commands.themesActive.mockResolvedValue(ok(pinned(LIGHT_ID, 'Light')))
    emit('theme-changed', { mode: 'pinned', resolved_id: LIGHT_ID, color_scheme: 'light' })
    await flushPromises()
    expect(radioOf('Light').checked).toBe(true)

    commands.themesList.mockResolvedValue(
      ok(themeList(customSummary(), customSummary({ id: OTHER_ID, name: 'Dawn' }))),
    )
    emit('core-resync')
    await flushPromises()
    expect(text()).toContain('Dawn')
  })

  it('says so when the themes cannot be loaded, and loads again on request', async () => {
    commands.themesList.mockResolvedValue(fail('internal.database', 'Database error'))
    await open()
    expect(alerts()).toEqual(['Your themes could not be loaded. Database error Try again'])
    expect(document.querySelectorAll('fieldset input[type="radio"]')).toHaveLength(0)

    commands.themesList.mockResolvedValue(ok(themeList()))
    await button('Try again').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual([])
    expect(radioOf('Dark')).toBeDefined()
  })

  it('stops listening when the page closes', async () => {
    await open()
    app.wrapper.unmount()
    commands.themesList.mockClear()
    emit('theme-changed')
    await flushPromises()
    expect(commands.themesList).not.toHaveBeenCalled()
    app = await mountApp('/settings')
  })
})

describe('built-in themes are read-only', () => {
  it('offers only Duplicate and Export for a built-in theme', async () => {
    await open()
    expect(actionsOf('Dark')).toEqual(['Duplicate “Dark”', 'Export… “Dark”'])
    expect(actionsOf('Light')).toEqual(['Duplicate “Light”', 'Export… “Light”'])
    expect(hasButton('Rename “Dark”')).toBe(false)
    expect(hasButton('Delete “Dark”')).toBe(false)
    expect(hasButton('Edit “Dark”')).toBe(false)
  })

  it('offers every action for a custom theme', async () => {
    await open()
    expect(actionsOf('Night')).toEqual([
      'Edit “Night”',
      'Duplicate “Night”',
      'Rename “Night”',
      'Export… “Night”',
      'Delete “Night”',
    ])
  })

  it('says that built-in themes cannot be changed', async () => {
    await open()
    expect(text()).toContain('Built-in themes cannot be changed. Duplicate one to make your own.')
  })
})

describe('duplicate', () => {
  it('copies a built-in theme, which is how to change it', async () => {
    commands.themesDuplicate.mockResolvedValue(
      ok(profileOf(customSummary({ id: OTHER_ID, name: 'Dark (copy)' }))),
    )
    await open()
    commands.themesList.mockResolvedValue(
      ok(themeList(customSummary(), customSummary({ id: OTHER_ID, name: 'Dark (copy)' }))),
    )
    await button('Duplicate “Dark”').trigger('click')
    await flushPromises()
    expect(commands.themesDuplicate).toHaveBeenCalledTimes(1)
    expect(commands.themesDuplicate).toHaveBeenCalledWith(DARK_ID, null)
    expect(text()).toContain('Created “Dark (copy)”.')
    expect(actionsOf('Dark (copy)')).toContain('Edit “Dark (copy)”')
  })

  it('copies a custom theme', async () => {
    commands.themesDuplicate.mockResolvedValue(
      ok(profileOf(customSummary({ id: OTHER_ID, name: 'Night (copy)' }))),
    )
    await open()
    await button('Duplicate “Night”').trigger('click')
    await flushPromises()
    expect(commands.themesDuplicate).toHaveBeenCalledWith(CUSTOM_ID, null)
  })

  it('shows a failed copy inline', async () => {
    commands.themesDuplicate.mockResolvedValue(
      fail('validation.invalid', 'You can have at most 500 custom themes'),
    )
    await open()
    await button('Duplicate “Dark”').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual([
      'The theme could not be duplicated. You can have at most 500 custom themes',
    ])
  })
})

describe('rename', () => {
  it('renames a custom theme through the core', async () => {
    commands.themesUpdate.mockResolvedValue(ok(profileOf(customSummary({ name: 'Dusk' }))))
    await open()
    await button('Rename “Night”').trigger('click')
    await flushPromises()
    expect(document.activeElement).toBe(field('New name of “Night”').element)
    expect((field('New name of “Night”').element as HTMLInputElement).value).toBe('Night')

    commands.themesList.mockResolvedValue(ok(themeList(customSummary({ name: 'Dusk' }))))
    await field('New name of “Night”').setValue('Dusk')
    await saveRename().trigger('click')
    await flushPromises()
    expect(commands.themesUpdate).toHaveBeenCalledTimes(1)
    expect(commands.themesUpdate).toHaveBeenCalledWith(CUSTOM_ID, { name: 'Dusk' })
    expect(radioOf('Dusk')).toBeDefined()
    expect(text()).not.toContain('Night')
    expect(alerts()).toEqual([])
  })

  it('shows a taken name inline and keeps the form open', async () => {
    commands.themesUpdate.mockResolvedValue(
      fail('theme.conflict', 'A theme with this name exists already', { id: DARK_ID }),
    )
    await open()
    await button('Rename “Night”').trigger('click')
    await field('New name of “Night”').setValue('dark')
    await saveRename().trigger('click')
    await flushPromises()
    expect(alerts()).toEqual(['A theme with this name exists already. Choose another name.'])
    const input = field('New name of “Night”')
    expect(input.attributes('aria-invalid')).toBe('true')
    expect(input.attributes('aria-describedby')).toBe(document.querySelector('[role="alert"]')?.id)
    expect((input.element as HTMLInputElement).value).toBe('dark')
  })

  it('shows the rule that a refused name broke', async () => {
    commands.themesUpdate.mockResolvedValue(
      fail('validation.invalid', 'The name must have 1 to 100 characters', { field: 'name' }),
    )
    await open()
    await button('Rename “Night”').trigger('click')
    await field('New name of “Night”').setValue('   ')
    await saveRename().trigger('click')
    await flushPromises()
    expect(alerts()).toEqual([
      'The theme could not be renamed. The name must have 1 to 100 characters',
    ])
  })

  it('does not call the core for an unchanged name', async () => {
    await open()
    await button('Rename “Night”').trigger('click')
    await saveRename().trigger('click')
    await flushPromises()
    expect(commands.themesUpdate).not.toHaveBeenCalled()
    expect(document.querySelector('.theme form')).toBeNull()
  })

  it('cancels with Cancel and with Escape, and gives the focus back', async () => {
    await open()
    await button('Rename “Night”').trigger('click')
    await field('New name of “Night”').setValue('Other')
    await button('Cancel').trigger('click')
    await flushPromises()
    expect(document.querySelector('.theme form')).toBeNull()
    expect(document.activeElement).toBe(button('Rename “Night”').element)

    await button('Rename “Night”').trigger('click')
    await field('New name of “Night”').setValue('Other')
    await field('New name of “Night”').trigger('keydown', { key: 'Escape' })
    await flushPromises()
    expect(document.querySelector('.theme form')).toBeNull()
    expect(commands.themesUpdate).not.toHaveBeenCalled()
    expect(text()).toContain('Night')
    expect(text()).not.toContain('Other')
  })
})

describe('delete', () => {
  it('asks first, and deletes through the core after the confirmation', async () => {
    commands.themesDelete.mockResolvedValue(ok(null))
    await open()
    await button('Delete “Night”').trigger('click')
    await flushPromises()
    expect(commands.themesDelete).not.toHaveBeenCalled()
    expect(text()).toContain('Delete “Night”?')
    expect(document.activeElement).toBe(button('Cancel').element)

    commands.themesList.mockResolvedValue(ok(themeList()))
    await button('Confirm delete').trigger('click')
    await flushPromises()
    expect(commands.themesDelete).toHaveBeenCalledTimes(1)
    expect(commands.themesDelete).toHaveBeenCalledWith(CUSTOM_ID)
    expect(hasButton('Delete “Night”')).toBe(false)
    expect(text()).not.toContain('Night')
  })

  it('does nothing when the user cancels', async () => {
    await open()
    await button('Delete “Night”').trigger('click')
    await button('Cancel').trigger('click')
    await flushPromises()
    expect(commands.themesDelete).not.toHaveBeenCalled()
    expect(text()).not.toContain('Delete “Night”?')
    expect(text()).toContain('Night')
  })

  it('says that deleting the theme in use returns to System mode', async () => {
    commands.themesActive.mockResolvedValue(ok(pinned(CUSTOM_ID, 'Night')))
    commands.themesDelete.mockResolvedValue(ok(null))
    await open()
    await button('Delete “Night”').trigger('click')
    expect(text()).toContain('GTT then follows your system')

    commands.themesActive.mockResolvedValue(ok(systemDark()))
    commands.themesList.mockResolvedValue(ok(themeList()))
    await button('Confirm delete').trigger('click')
    await flushPromises()
    expect(radioOf('System').checked).toBe(true)
  })

  it('does not say it for a theme that is not in use', async () => {
    await open()
    await button('Delete “Night”').trigger('click')
    expect(text()).not.toContain('GTT then follows')
  })

  it('shows a refusal inline', async () => {
    commands.themesDelete.mockResolvedValue(
      fail('theme.read_only', 'Built-in themes are read-only'),
    )
    await open()
    await button('Delete “Night”').trigger('click')
    await button('Confirm delete').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual([
      'Built-in themes cannot be changed. Duplicate it to make a copy that you can change.',
    ])
  })

  it('reloads the list when the theme is already gone', async () => {
    commands.themesDelete.mockResolvedValue(fail('theme.not_found', 'There is no such theme'))
    await open()
    commands.themesList.mockResolvedValue(ok(themeList()))
    await button('Delete “Night”').trigger('click')
    await button('Confirm delete').trigger('click')
    await flushPromises()
    expect(hasButton('Delete “Night”')).toBe(false)
  })
})

describe('import and export', () => {
  it('imports through a picker that Rust opens: the page sends no path', async () => {
    commands.themesImportViaPicker.mockResolvedValue(
      ok({ profile: profileOf(customSummary({ id: OTHER_ID, name: 'Dawn' })), issues: [] }),
    )
    await open()
    commands.themesList.mockResolvedValue(
      ok(themeList(customSummary(), customSummary({ id: OTHER_ID, name: 'Dawn' }))),
    )
    await button('Import…').trigger('click')
    await flushPromises()
    expect(commands.themesImportViaPicker).toHaveBeenCalledTimes(1)
    expect(commands.themesImportViaPicker).toHaveBeenCalledWith()
    expect(text()).toContain('Imported “Dawn”.')
    expect(text()).not.toContain('needed repairs')
    expect(radioOf('Dawn')).toBeDefined()
    expect(alerts()).toEqual([])
  })

  it('says nothing and changes nothing when the user cancels the import', async () => {
    commands.themesImportViaPicker.mockResolvedValue(ok(null))
    await open()
    commands.themesList.mockClear()
    await button('Import…').trigger('click')
    await flushPromises()
    expect(commands.themesImportViaPicker).toHaveBeenCalledTimes(1)
    expect(text()).not.toContain('Imported')
    expect(alerts()).toEqual([])
    expect(commands.themesList).not.toHaveBeenCalled()
    expect(button('Import…').attributes('disabled')).toBeUndefined()
  })

  it('lists what the core repaired in an imported file', async () => {
    const issues = Array.from({ length: 8 }, (_, index) => ({
      path: `colors.key${index}`,
      code: 'invalid' as const,
      message: `"colors.key${index}" must be a color; the default was used.`,
    }))
    commands.themesImportViaPicker.mockResolvedValue(
      ok({ profile: profileOf(customSummary({ id: OTHER_ID, name: 'Dawn' })), issues }),
    )
    await open()
    await button('Import…').trigger('click')
    await flushPromises()
    expect(text()).toContain('Imported “Dawn”.')
    expect(text()).toContain('The file needed repairs.')
    const listed = [...document.querySelectorAll('.notice li')].map((li) => li.textContent)
    expect(listed).toEqual([
      '"colors.key0" must be a color; the default was used.',
      '"colors.key1" must be a color; the default was used.',
      '"colors.key2" must be a color; the default was used.',
      '"colors.key3" must be a color; the default was used.',
      '"colors.key4" must be a color; the default was used.',
      'And 3 more.',
    ])
  })

  it('shows text from a file as text, not as HTML', async () => {
    commands.themesImportViaPicker.mockResolvedValue(
      ok({
        profile: profileOf(customSummary({ id: OTHER_ID, name: '<img src=x onerror=alert(1)>' })),
        issues: [
          { path: '<b>x</b>', code: 'unknown_key' as const, message: 'Unknown key "<b>x</b>"' },
        ],
      }),
    )
    await open()
    await button('Import…').trigger('click')
    await flushPromises()
    expect(text()).toContain('Imported “<img src=x onerror=alert(1)>”.')
    expect(text()).toContain('Unknown key "<b>x</b>"')
    expect(document.querySelector('.notice img, .notice b')).toBeNull()
  })

  it('shows a refused file inline', async () => {
    commands.themesImportViaPicker.mockResolvedValue(
      fail('validation.invalid', 'Theme files can be at most 256 KiB', { field: 'file' }),
    )
    await open()
    await button('Import…').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual(['This file cannot be imported. Theme files can be at most 256 KiB'])
    expect(button('Import…').attributes('disabled')).toBeUndefined()
  })

  it('shows a file that cannot be read inline', async () => {
    commands.themesImportViaPicker.mockResolvedValue(fail('internal.io', 'File system error'))
    await open()
    await button('Import…').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual(['This file cannot be imported. File system error'])
  })

  it('does not open a second picker while one is open', async () => {
    const pending = deferred<unknown>()
    commands.themesImportViaPicker.mockReturnValue(pending.promise as never)
    await open()
    await button('Import…').trigger('click')
    await flushPromises()
    expect(button('Import…').attributes('disabled')).toBeDefined()
    expect(button('Export… “Dark”').attributes('disabled')).toBeDefined()
    await button('Import…').trigger('click')
    expect(commands.themesImportViaPicker).toHaveBeenCalledTimes(1)

    pending.resolve(ok(null))
    await flushPromises()
    expect(button('Import…').attributes('disabled')).toBeUndefined()
  })

  it('exports a theme by its id: the page sends no path and no file name', async () => {
    commands.themesExportViaPicker.mockResolvedValue(ok(true))
    await open()
    await button('Export… “Night”').trigger('click')
    await flushPromises()
    expect(commands.themesExportViaPicker).toHaveBeenCalledTimes(1)
    expect(commands.themesExportViaPicker).toHaveBeenCalledWith(CUSTOM_ID)
    expect(text()).toContain('Exported “Night”.')
    expect(alerts()).toEqual([])
  })

  it('exports a built-in theme too', async () => {
    commands.themesExportViaPicker.mockResolvedValue(ok(true))
    await open()
    await button('Export… “Light”').trigger('click')
    await flushPromises()
    expect(commands.themesExportViaPicker).toHaveBeenCalledWith(LIGHT_ID)
    expect(text()).toContain('Exported “Light”.')
  })

  it('says nothing when the user cancels the export', async () => {
    commands.themesExportViaPicker.mockResolvedValue(ok(false))
    await open()
    await button('Export… “Night”').trigger('click')
    await flushPromises()
    expect(commands.themesExportViaPicker).toHaveBeenCalledTimes(1)
    expect(text()).not.toContain('Exported')
    expect(alerts()).toEqual([])
    expect(button('Export… “Night”').attributes('disabled')).toBeUndefined()
  })

  it('shows a failed export inline', async () => {
    commands.themesExportViaPicker.mockResolvedValue(fail('internal.io', 'File system error'))
    await open()
    await button('Export… “Night”').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual(['The theme could not be exported. File system error'])
    expect(text()).not.toContain('Exported “Night”.')
  })

  it('reloads the list when the theme to export is gone', async () => {
    commands.themesExportViaPicker.mockResolvedValue(
      fail('theme.not_found', 'There is no such theme'),
    )
    await open()
    commands.themesList.mockResolvedValue(ok(themeList()))
    await button('Export… “Night”').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual(['This theme no longer exists. It may have been deleted.'])
    expect(hasButton('Export… “Night”')).toBe(false)
  })

  it('clears an old message when the next action starts', async () => {
    commands.themesExportViaPicker.mockResolvedValueOnce(ok(true))
    commands.themesExportViaPicker.mockResolvedValueOnce(ok(false))
    await open()
    await button('Export… “Night”').trigger('click')
    await flushPromises()
    expect(text()).toContain('Exported “Night”.')
    await button('Export… “Dark”').trigger('click')
    await flushPromises()
    expect(text()).not.toContain('Exported')
  })
})

describe('the editor in the page', () => {
  it('opens for a custom theme, previews it, and shows the active theme again when closed', async () => {
    commands.themesGet.mockResolvedValue(
      ok({
        ...profileOf(customSummary()),
        document: { ...structuredClone(LIGHT_THEME) } as unknown,
      } as never),
    )
    await open()
    expect(root.style.getPropertyValue('--color-background')).toBe('#1e2030')

    await button('Edit “Night”').trigger('click')
    await flushPromises()
    expect(commands.themesGet).toHaveBeenCalledWith(CUSTOM_ID)
    expect(document.querySelector('.appearance h3')?.textContent).toBe('Edit “Night”')
    expect(button('Edit “Night”').attributes('disabled')).toBeDefined()
    expect(root.style.getPropertyValue('--color-background')).toBe('#f3f5fa')

    await button('Done').trigger('click')
    await flushPromises()
    expect(document.querySelector('.appearance h3')).toBeNull()
    expect(root.style.getPropertyValue('--color-background')).toBe('#1e2030')
    expect(document.activeElement).toBe(button('Edit “Night”').element)
  })

  it('shows a theme that cannot be opened inline', async () => {
    commands.themesGet.mockResolvedValue(fail('theme.not_found', 'There is no such theme'))
    await open()
    await button('Edit “Night”').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual(['This theme no longer exists. It may have been deleted.'])
    expect(document.querySelector('.appearance h3')).toBeNull()
  })

  it('closes when its theme is deleted, and shows the new name when it is renamed', async () => {
    commands.themesDelete.mockResolvedValue(ok(null))
    commands.themesUpdate.mockResolvedValue(ok(profileOf(customSummary({ name: 'Dusk' }))))
    await open()
    await button('Edit “Night”').trigger('click')
    await flushPromises()

    commands.themesList.mockResolvedValue(ok(themeList(customSummary({ name: 'Dusk' }))))
    await button('Rename “Night”').trigger('click')
    await field('New name of “Night”').setValue('Dusk')
    await saveRename().trigger('click')
    await flushPromises()
    expect(document.querySelector('.appearance h3')?.textContent).toBe('Edit “Dusk”')

    commands.themesList.mockResolvedValue(ok(themeList()))
    await button('Delete “Dusk”').trigger('click')
    await button('Confirm delete').trigger('click')
    await flushPromises()
    expect(document.querySelector('.appearance h3')).toBeNull()
    expect(root.style.getPropertyValue('--color-background')).toBe('#1e2030')
  })
})
