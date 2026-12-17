import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ShortcutOutcome } from '../bindings'
import { importedGame, importSummary, legacySummary } from '../transfer/fixtures'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import { commands, fail, ok, resetCore } from '../test/core'
import { deferred } from '../test/deferred'
import { alerts, button, field, hasButton, text } from '../test/dom'

vi.mock('../bindings', () => import('../test/core'))

const EXPORT = 'Export… all data'
const IMPORT = 'Import… from a GTT export file'
const LEGACY = 'Import from Gameplay Time Tracker 2…'

let app: Awaited<ReturnType<typeof mountApp>>

async function open(): Promise<void> {
  app = await mountApp('/settings')
  await flushPromises()
}

beforeEach(() => {
  resetCore()
  commands.settingsSet.mockResolvedValue(ok(null))
  commands.transferExportViaPicker.mockResolvedValue(ok(false))
  commands.transferImportViaPicker.mockResolvedValue(ok(null))
  commands.legacyImportViaPicker.mockResolvedValue(ok(null))
})
afterEach(() => {
  app.wrapper.unmount()
  resetStores()
  vi.restoreAllMocks()
})

/** Whether the Export, Import and Import from v2 buttons are disabled, in that order. */
const disabledButtons = (): boolean[] =>
  [EXPORT, IMPORT, LEGACY].map((name) => button(name).attributes('disabled') !== undefined)

const statuses = (): string[] =>
  [...document.querySelectorAll('[role="status"]')].map((s) =>
    (s.textContent ?? '').replace(/\s+/g, ' ').trim(),
  )

/** The Data section, so a test does not read another section by mistake. */
function section(): HTMLElement {
  const found = document.querySelector<HTMLElement>('[aria-labelledby="settings-data"]')
  if (!found) throw new Error('no Data section')
  return found
}
const dataText = (): string => text(section())

describe('the Data section', () => {
  it('sits after the Stats section and has its own heading', async () => {
    await open()
    const headings = [...document.querySelectorAll('h2')].map((h) => h.textContent)
    expect(headings.indexOf('Data')).toBe(headings.indexOf('Stats') + 1)
  })

  it('shows no result and starts no command when it opens', async () => {
    await open()
    expect(alerts()).toEqual([])
    expect(statuses()).toEqual([])
    expect(commands.transferExportViaPicker).not.toHaveBeenCalled()
    expect(commands.transferImportViaPicker).not.toHaveBeenCalled()
    expect(commands.legacyImportViaPicker).not.toHaveBeenCalled()
    expect(commands.legacyDetect).not.toHaveBeenCalled()
  })
})

describe('the database backup toggle', () => {
  const LABEL = 'Back up the database when GTT quits'

  /** The checkbox inside the label with this text. */
  function box(): HTMLInputElement {
    const label = [...section().querySelectorAll('label')].find((l) =>
      l.textContent?.includes(LABEL),
    )
    const input = label?.querySelector('input')
    if (!input) throw new Error('no backup checkbox')
    return input
  }

  it('shows the stored value', async () => {
    commands.settingsGetAll.mockResolvedValue(ok({ 'data.backup_db_on_exit': true }))
    await open()
    expect(box().checked).toBe(true)
  })

  it('shows it off when the core says so', async () => {
    commands.settingsGetAll.mockResolvedValue(ok({ 'data.backup_db_on_exit': false }))
    await open()
    expect(box().checked).toBe(false)
  })

  it('stores a change through the core, and nothing else', async () => {
    commands.settingsGetAll.mockResolvedValue(ok({ 'data.backup_db_on_exit': true }))
    await open()
    box().checked = false
    box().dispatchEvent(new Event('change'))
    await flushPromises()
    expect(commands.settingsSet).toHaveBeenCalledTimes(1)
    expect(commands.settingsSet).toHaveBeenCalledWith('data.backup_db_on_exit', false)
    expect(alerts()).toEqual([])
  })

  it('shows a refusal of the core, and the box shows the stored value again', async () => {
    commands.settingsGetAll.mockResolvedValue(ok({ 'data.backup_db_on_exit': true }))
    commands.settingsSet.mockResolvedValue(fail('settings.invalid_value', 'expected true or false'))
    await open()
    box().checked = false
    box().dispatchEvent(new Event('change'))
    await flushPromises()
    expect(alerts()).toEqual(['expected true or false'])
    expect(box().checked).toBe(true)
  })

  it('says what it does: one copy a day, the last 7, in the data folder, with no path', async () => {
    await open()
    const content = dataText()
    expect(content).toContain('at most one copy a day')
    expect(content).toContain('keeps the last 7')
    expect(content).toContain('its data folder')
    // The help names the folder, never a real location.
    expect(content).not.toMatch(/\/home|\/Users|[A-Z]:\\|AppData|\.local/)
  })
})

describe('export', () => {
  it('opens the picker through the core and says when the file is written', async () => {
    commands.transferExportViaPicker.mockResolvedValue(ok(true))
    await open()
    await button(EXPORT).trigger('click')
    await flushPromises()
    // The page sends nothing: no path, no name.
    expect(commands.transferExportViaPicker).toHaveBeenCalledTimes(1)
    expect(commands.transferExportViaPicker).toHaveBeenCalledWith()
    expect(statuses()).toEqual(['Exported your data to the file that you chose.'])
    expect(alerts()).toEqual([])
    expect(dataText()).toContain('no images and no secrets')
    expect(dataText()).toContain('a session that is still running is left out')
  })

  it('shows nothing when the user cancels the save dialog', async () => {
    await open()
    await button(EXPORT).trigger('click')
    await flushPromises()
    expect(commands.transferExportViaPicker).toHaveBeenCalledTimes(1)
    expect(statuses()).toEqual([])
    expect(alerts()).toEqual([])
    expect(button(EXPORT).attributes('disabled')).toBeUndefined()
  })

  it('shows an error in plain words, and no success', async () => {
    commands.transferExportViaPicker.mockResolvedValue(
      fail('internal.io', 'A file could not be read or written'),
    )
    await open()
    await button(EXPORT).trigger('click')
    await flushPromises()
    expect(alerts()).toEqual([
      'The export failed, and no file was written. A file could not be read or written',
    ])
    expect(statuses()).toEqual([])
    expect(button(EXPORT).attributes('disabled')).toBeUndefined()
  })

  it('shows an error that did not come from the core', async () => {
    commands.transferExportViaPicker.mockRejectedValue(new Error('bridge is down'))
    await open()
    await button(EXPORT).trigger('click')
    await flushPromises()
    expect(alerts()).toEqual(['The export failed, and no file was written. bridge is down'])
  })

  it('clears the last result when it starts again', async () => {
    commands.transferExportViaPicker.mockResolvedValueOnce(ok(true))
    await open()
    await button(EXPORT).trigger('click')
    await flushPromises()
    expect(statuses()).toHaveLength(1)
    await button(EXPORT).trigger('click')
    await flushPromises()
    expect(statuses()).toEqual([])
  })
})

describe('import of a GTT export', () => {
  it('offers merge and replace, with merge chosen', async () => {
    await open()
    expect((field('Merge into my data').element as HTMLInputElement).checked).toBe(true)
    expect((field('Replace all my data').element as HTMLInputElement).checked).toBe(false)
    const group = section().querySelector('[role="radiogroup"]')
    expect(document.getElementById(group?.getAttribute('aria-labelledby') ?? '')?.textContent).toBe(
      'When you import a file',
    )
  })

  it('words replace clearly: it deletes, and the core asks before it does', async () => {
    await open()
    const content = dataText()
    expect(content).toContain('Replace all my data')
    expect(content).toContain(
      'Deletes every game with its sessions, launch configs and process matchers, every custom theme and the exported settings, then imports the file.',
    )
    expect(content).toContain('Before it changes anything, GTT asks you in a dialog')
    expect(content).toContain('makes a backup of its database first')
  })

  it('merges by default, and sends only the mode', async () => {
    await open()
    await button(IMPORT).trigger('click')
    await flushPromises()
    expect(commands.transferImportViaPicker).toHaveBeenCalledTimes(1)
    expect(commands.transferImportViaPicker).toHaveBeenCalledWith('merge')
  })

  it('replaces when the user chooses replace', async () => {
    await open()
    await field('Replace all my data').setValue(true)
    await button(IMPORT).trigger('click')
    await flushPromises()
    expect(commands.transferImportViaPicker).toHaveBeenCalledWith('replace')
  })

  it('shows the summary of a merge as text', async () => {
    commands.transferImportViaPicker.mockResolvedValue(
      ok({
        outcome: 'imported',
        summary: importSummary({
          games: { new: 3, changed: 1, unchanged: 2, skipped: 4 },
          unconfirmed_launch_configs: 2,
        }),
      }),
    )
    await open()
    await button(IMPORT).trigger('click')
    await flushPromises()
    const content = dataText()
    expect(content).toContain('Import finished')
    expect(statuses()).toEqual(['The file was merged into your data.'])
    // One row per kind, with its four counts.
    const rows = [...section().querySelectorAll('tbody tr')].map((row) =>
      [...row.children].map((cell) => (cell.textContent ?? '').trim()),
    )
    expect(rows).toEqual([
      ['Games', '3', '1', '2', '4'],
      ['Launch configs', '1', '0', '0', '0'],
      ['Process matchers', '1', '0', '0', '0'],
      ['Sessions', '2', '0', '0', '0'],
      ['Themes', '0', '0', '0', '0'],
      ['Save backup settings', '0', '0', '0', '0'],
    ])
    // Launch configs ask on the first Play; snapshots are never in a file.
    expect(content).toContain(
      '2 launch configs added or changed. GTT asks before it starts each one for the first time, so press Play once to confirm it.',
    )
    expect(content).toContain(
      'An export file holds the save backup settings, but never the snapshots themselves or the folder where GTT keeps them.',
    )
    expect(content).toContain('Imported games come without images.')
    expect(content).not.toContain('Deleted before the import')
    expect(alerts()).toEqual([])
  })

  it('shows what a replace deleted', async () => {
    commands.transferImportViaPicker.mockResolvedValue(
      ok({
        outcome: 'imported',
        summary: importSummary({
          mode: 'replace',
          deleted: {
            games: 5,
            launch_configs: 6,
            matchers: 7,
            sessions: 1,
            themes: 0,
            games_kept_for_backups: 0,
          },
        }),
      }),
    )
    await open()
    await field('Replace all my data').setValue(true)
    await button(IMPORT).trigger('click')
    await flushPromises()
    expect(statuses()).toEqual(['Your data was replaced with the contents of the file.'])
    expect(dataText()).toContain(
      'Deleted before the import: 5 games, 1 session, 6 launch configs, 7 process matchers, 0 themes.',
    )
  })

  it('says the launch config note also when no config was added', async () => {
    commands.transferImportViaPicker.mockResolvedValue(
      ok({ outcome: 'imported', summary: importSummary({ unconfirmed_launch_configs: 0 }) }),
    )
    await open()
    await button(IMPORT).trigger('click')
    await flushPromises()
    expect(dataText()).toContain(
      'GTT asks before it starts a launch config from an import for the first time.',
    )
  })

  it('lists the skipped entries by kind and reason, in plain words', async () => {
    commands.transferImportViaPicker.mockResolvedValue(
      ok({
        outcome: 'imported',
        summary: importSummary({
          skipped: [
            { kind: 'session', id: 'secret-id-a', reason: 'overlap' },
            { kind: 'session', id: 'secret-id-b', reason: 'overlap' },
            { kind: 'session', id: 'secret-id-c', reason: 'already_present' },
            { kind: 'game', id: 'secret-id-d', reason: 'legacy_key_taken' },
            { kind: 'theme', id: 'secret-id-e', reason: 'builtin_theme' },
            { kind: 'matcher', id: 'secret-id-f', reason: 'duplicate_matcher' },
          ],
          skipped_total: 9,
        }),
      }),
    )
    await open()
    await button(IMPORT).trigger('click')
    await flushPromises()
    const items = [...section().querySelectorAll('li')].map((li) =>
      (li.textContent ?? '').replace(/\s+/g, ' ').trim(),
    )
    expect(items).toContain('2 sessions skipped: an overlap with a session of the same game.')
    expect(items).toContain('1 session skipped: already in your data.')
    expect(items).toContain(
      '1 game skipped: the same Gameplay Time Tracker 2 game is in your library already.',
    )
    expect(items).toContain('1 theme skipped: the ID belongs to a built-in theme.')
    expect(items).toContain(
      '1 process matcher skipped: the game has a process matcher with this kind and value already.',
    )
    expect(items).toContain('3 more entries skipped, not listed here.')
    // No ID from the file is shown.
    expect(dataText()).not.toContain('secret-id')
  })

  it('shows the settings that changed and the keys that were skipped', async () => {
    commands.transferImportViaPicker.mockResolvedValue(
      ok({
        outcome: 'imported',
        summary: importSummary({
          settings_changed: ['ui.layout', 'stats.week_start'],
          settings_skipped: ['future.setting', 'startup.launch_on_login'],
          settings_skipped_total: 5,
        }),
      }),
    )
    await open()
    await button(IMPORT).trigger('click')
    await flushPromises()
    const content = dataText()
    expect(content).toContain('2 settings changed: ui.layout, stats.week_start.')
    expect(content).toContain(
      '5 settings in the file skipped, because this version of GTT does not know them or does not import them: future.setting, startup.launch_on_login and 3 more, not listed here.',
    )
  })

  it('shows the repaired theme values', async () => {
    commands.transferImportViaPicker.mockResolvedValue(
      ok({
        outcome: 'imported',
        summary: importSummary({
          themes: { new: 1, changed: 0, unchanged: 0, skipped: 0 },
          theme_repairs: [
            { theme_id: 't1', path: 'colors.text', code: 'invalid' },
            { theme_id: 't1', path: 'shape.radiusMedium', code: 'missing' },
            { theme_id: 't1', path: 'colors.nope', code: 'unknown_key' },
          ],
          theme_repairs_total: 25,
        }),
      }),
    )
    await open()
    await button(IMPORT).trigger('click')
    await flushPromises()
    const content = dataText()
    expect(content).toContain('25 values in imported themes needed repair.')
    expect(content).toContain('colors.text was not valid')
    expect(content).toContain('shape.radiusMedium was missing')
    expect(content).toContain('colors.nope is not a theme setting that GTT knows, and was dropped')
    expect(content).toContain('And 22 more, not listed here.')
  })

  it('shows text from the file as text, never as markup', async () => {
    const hostile = '<img src=x onerror=alert(1)>'
    commands.transferImportViaPicker.mockResolvedValue(
      ok({
        outcome: 'imported',
        summary: importSummary({
          settings_changed: [hostile],
          settings_skipped: [hostile],
          settings_skipped_total: 1,
          theme_repairs: [{ theme_id: 't1', path: hostile, code: 'invalid' }],
          theme_repairs_total: 1,
        }),
      }),
    )
    await open()
    await button(IMPORT).trigger('click')
    await flushPromises()
    expect(section().querySelector('img')).toBeNull()
    expect(dataText()).toContain(hostile)
  })

  it('shows nothing when the user declines the confirmation', async () => {
    commands.transferImportViaPicker.mockResolvedValue(ok({ outcome: 'declined' }))
    await open()
    await button(IMPORT).trigger('click')
    await flushPromises()
    expect(commands.transferImportViaPicker).toHaveBeenCalledTimes(1)
    expect(statuses()).toEqual([])
    expect(alerts()).toEqual([])
    expect(dataText()).not.toContain('Import finished')
    expect(button(IMPORT).attributes('disabled')).toBeUndefined()
  })

  it('shows nothing when the user closes the picker', async () => {
    commands.transferImportViaPicker.mockResolvedValue(ok(null))
    await open()
    await button(IMPORT).trigger('click')
    await flushPromises()
    expect(statuses()).toEqual([])
    expect(alerts()).toEqual([])
    expect(dataText()).not.toContain('Import finished')
  })

  it('never confirms by itself: the dialog is the core, not the page', async () => {
    const confirm = vi.spyOn(window, 'confirm')
    commands.transferImportViaPicker.mockResolvedValue(ok({ outcome: 'declined' }))
    await open()
    await field('Replace all my data').setValue(true)
    await button(IMPORT).trigger('click')
    await flushPromises()
    expect(confirm).not.toHaveBeenCalled()
    // One call, and the page never asked the core a second time, for instance after a decline.
    expect(commands.transferImportViaPicker).toHaveBeenCalledTimes(1)
  })

  it('loads the games and the settings again after an import', async () => {
    commands.transferImportViaPicker.mockResolvedValue(
      ok({ outcome: 'imported', summary: importSummary() }),
    )
    await open()
    const games = commands.gamesList.mock.calls.length
    const settings = commands.settingsGetAll.mock.calls.length
    await button(IMPORT).trigger('click')
    await flushPromises()
    expect(commands.gamesList.mock.calls.length).toBeGreaterThan(games)
    expect(commands.settingsGetAll.mock.calls.length).toBeGreaterThan(settings)
  })

  it('loads nothing again after a decline or a cancel', async () => {
    commands.transferImportViaPicker.mockResolvedValue(ok({ outcome: 'declined' }))
    await open()
    const games = commands.gamesList.mock.calls.length
    await button(IMPORT).trigger('click')
    await flushPromises()
    expect(commands.gamesList.mock.calls.length).toBe(games)
  })

  it.each([
    [
      'transfer.invalid_file',
      'The file cannot be imported: games[3].name is not a valid name',
      undefined,
      'This file cannot be imported, and your data is unchanged. The file cannot be imported: games[3].name is not a valid name',
    ],
    [
      'transfer.too_large',
      'The file is larger than 32 MiB, so it cannot be an export of GTT',
      undefined,
      'This file is too large to be a GTT export, so it was not imported.',
    ],
    [
      'transfer.unsupported_version',
      'The file uses export format version 2',
      { found: 2, supported: 1 },
      'This file was made by a newer version of GTT (export format version 2). This version reads up to version 1. Update GTT, then import the file again.',
    ],
    [
      'transfer.session_running',
      'A game is running. Close it, then replace the data',
      undefined,
      'A game is running. Close it, then try again.',
    ],
    [
      'transfer.backup_failed',
      'The database could not be backed up, so nothing was imported',
      undefined,
      'GTT could not make a backup of its database first, so it imported nothing. Your data is unchanged.',
    ],
    [
      'internal.io',
      'A file could not be read or written',
      undefined,
      'The file could not be imported. A file could not be read or written',
    ],
  ])('shows %s in plain words, with no summary', async (code, message, details, expected) => {
    commands.transferImportViaPicker.mockResolvedValue(fail(code, message, details))
    await open()
    await button(IMPORT).trigger('click')
    await flushPromises()
    expect(alerts()).toEqual([expected])
    expect(dataText()).not.toContain('Import finished')
    expect(button(IMPORT).attributes('disabled')).toBeUndefined()
  })

  it('says why a replace stopped while a game runs', async () => {
    commands.transferImportViaPicker.mockResolvedValue(
      fail('transfer.session_running', 'A game is running. Close it, then replace the data'),
    )
    await open()
    await field('Replace all my data').setValue(true)
    await button(IMPORT).trigger('click')
    await flushPromises()
    expect(alerts()).toEqual([
      'A game is running. Replacing your data would delete it under the tracker. Close the game, then try again.',
    ])
  })

  it('disables the buttons while the import runs, and starts it only once', async () => {
    const pending = deferred()
    commands.transferImportViaPicker.mockReturnValue(pending.promise)
    await open()
    // Two clicks before the page can draw the disabled button.
    void button(IMPORT).trigger('click')
    void button(IMPORT).trigger('click')
    await flushPromises()
    expect(commands.transferImportViaPicker).toHaveBeenCalledTimes(1)
    expect(disabledButtons()).toEqual([true, true, true])
    expect((field('Merge into my data').element as HTMLInputElement).disabled).toBe(true)
    // Another action does not start while one runs.
    await button(EXPORT).trigger('click')
    await button(LEGACY).trigger('click')
    expect(commands.transferExportViaPicker).not.toHaveBeenCalled()
    expect(commands.legacyImportViaPicker).not.toHaveBeenCalled()

    pending.resolve(ok({ outcome: 'declined' }))
    await flushPromises()
    expect(disabledButtons()).toEqual([false, false, false])
  })

  it('does not start two exports either', async () => {
    const pending = deferred()
    commands.transferExportViaPicker.mockReturnValue(pending.promise)
    await open()
    void button(EXPORT).trigger('click')
    void button(EXPORT).trigger('click')
    await flushPromises()
    expect(commands.transferExportViaPicker).toHaveBeenCalledTimes(1)
    pending.resolve(ok(false))
    await flushPromises()
  })

  it('puts the focus back on the button when it is done', async () => {
    commands.transferImportViaPicker.mockResolvedValue(ok({ outcome: 'declined' }))
    await open()
    await button(IMPORT).trigger('click')
    await flushPromises()
    expect(document.activeElement).toBe(button(IMPORT).element)
  })

  it('is reachable by keyboard: every control is a real button or radio', async () => {
    await open()
    for (const name of [EXPORT, IMPORT, LEGACY]) {
      const element = button(name).element
      expect(element.tagName).toBe('BUTTON')
      expect(element.getAttribute('type')).toBe('button')
      expect(element.getAttribute('tabindex')).toBeNull()
    }
    // The visible label stays inside the accessible name of the buttons that share a word with another section.
    expect(button(EXPORT).text()).toBe('Export…')
    expect(button(IMPORT).text()).toBe('Import…')
    expect(button(IMPORT).attributes('aria-label')).toContain(button(IMPORT).text())
    expect(button(EXPORT).attributes('aria-label')).toContain(button(EXPORT).text())
  })
})

const done = (summary = legacySummary(), startup_shortcut: ShortcutOutcome = 'none') =>
  ok({ outcome: 'imported' as const, summary, startup_shortcut })

describe('import from Gameplay Time Tracker 2', () => {
  it('opens the folder picker through the core and sends nothing', async () => {
    await open()
    await button(LEGACY).trigger('click')
    await flushPromises()
    expect(commands.legacyImportViaPicker).toHaveBeenCalledTimes(1)
    expect(commands.legacyImportViaPicker).toHaveBeenCalledWith()
    expect(commands.legacyImportDetected).not.toHaveBeenCalled()
  })

  it('explains the folder to choose', async () => {
    await open()
    const content = dataText()
    expect(content).toContain('Choose the folder that holds its data.json and settings.json.')
    expect(content).toContain('GTT only reads the files')
  })

  it('shows nothing when the user closes the picker', async () => {
    await open()
    await button(LEGACY).trigger('click')
    await flushPromises()
    expect(statuses()).toEqual([])
    expect(alerts()).toEqual([])
    expect(button(LEGACY).attributes('disabled')).toBeUndefined()
  })

  it('shows nothing when the user declines the confirmation', async () => {
    commands.legacyImportViaPicker.mockResolvedValue(ok({ outcome: 'declined' }))
    await open()
    await button(LEGACY).trigger('click')
    await flushPromises()
    expect(statuses()).toEqual([])
    expect(alerts()).toEqual([])
    expect(dataText()).not.toContain('finished')
  })

  it('shows the games imported, and the playtime that became imported time', async () => {
    commands.legacyImportViaPicker.mockResolvedValue(
      done(
        legacySummary({
          games: [
            importedGame({ id: 'g1', name: 'Hades', total_seconds: 3600 }),
            importedGame({
              id: 'g2',
              name: 'Celeste',
              total_seconds: 5400,
              session: false,
              no_session: 'no_date',
            }),
          ],
        }),
      ),
    )
    await open()
    await button(LEGACY).trigger('click')
    await flushPromises()
    const content = dataText()
    expect(content).toContain('Import from Gameplay Time Tracker 2 finished')
    expect(statuses()).toEqual(['Imported 2 games, with 2 h 30 m of playtime in all.'])
    expect(content).toContain("The playtime before each game's last session became imported time.")
    expect(content).toContain(
      'For 1 game, v2 had no usable last session, so all of the playtime is imported time.',
    )
    // The list of games is there, and says what is different about one.
    const games = [...section().querySelectorAll('details li')].map((li) =>
      (li.textContent ?? '').replace(/\s+/g, ' ').trim(),
    )
    expect(games).toEqual([
      'Hades: 1 h 0 m',
      'Celeste: 1 h 30 m (all of its playtime is imported time, because v2 did not record when it was last played)',
    ])
  })

  it('says when no game was imported', async () => {
    commands.legacyImportViaPicker.mockResolvedValue(done(legacySummary({ games: [] })))
    await open()
    await button(LEGACY).trigger('click')
    await flushPromises()
    expect(statuses()).toEqual(['No game was imported.'])
    expect(section().querySelector('details')).toBeNull()
  })

  it('lists the skipped entries with their reasons in plain words', async () => {
    commands.legacyImportViaPicker.mockResolvedValue(
      done(
        legacySummary({
          skipped: [
            { index: 0, name: 'Hades', reason: 'already_imported' },
            { index: 3, name: null, reason: 'invalid_name' },
            { index: 4, name: 'Doom', reason: 'too_much_playtime' },
            { index: 5, name: 'Quake', reason: 'same_program' },
            { index: 6, name: 'Celeste', reason: 'duplicate_in_file' },
          ],
        }),
      ),
    )
    await open()
    await button(LEGACY).trigger('click')
    await flushPromises()
    const content = dataText()
    expect(content).toContain(
      'Hades was skipped because it was imported before (or the game was deleted since).',
    )
    expect(content).toContain(
      'Entry 4 (no usable name) was skipped because its name is empty or holds characters that GTT cannot use.',
    )
    expect(content).toContain(
      'Doom was skipped because it has more than 100 000 hours of playtime.',
    )
    expect(content).toContain(
      'Quake was skipped because a game in your library already starts the same program.',
    )
    expect(content).toContain(
      'Celeste was skipped because an earlier entry is the same game, or starts the same program.',
    )
  })

  it('notes a game that has no launch config or no matcher, and why', async () => {
    commands.legacyImportViaPicker.mockResolvedValue(
      done(
        legacySummary({
          games: [
            importedGame({ name: 'A', launch_config: false, path_issue: 'invalid' }),
            importedGame({ id: 'g2', name: 'B', launch_config: false, path_issue: 'empty' }),
            importedGame({
              id: 'g3',
              name: 'C',
              launch_config: false,
              path_issue: 'invalid_arguments',
              matcher: false,
            }),
          ],
        }),
      ),
    )
    await open()
    await button(LEGACY).trigger('click')
    await flushPromises()
    const games = [...section().querySelectorAll('details li')].map((li) =>
      (li.textContent ?? '').replace(/\s+/g, ' ').trim(),
    )
    expect(games[0]).toContain('no launch config: its program path cannot be used')
    expect(games[1]).toContain('no launch config: v2 had no program path for it')
    expect(games[2]).toContain('no launch config: its launch arguments cannot be used')
    expect(games[2]).toContain('no process matcher, so GTT counts no new playtime for it')
  })

  it('says that launch configs ask on the first Play', async () => {
    commands.legacyImportViaPicker.mockResolvedValue(done())
    await open()
    await button(LEGACY).trigger('click')
    await flushPromises()
    expect(dataText()).toContain(
      'GTT asks before it starts an imported launch config for the first time, so press Play once to confirm each game.',
    )
  })

  it('says on Linux that no launch config was made', async () => {
    commands.legacyImportViaPicker.mockResolvedValue(
      done(
        legacySummary({
          launch_configs_supported: false,
          games: [importedGame({ launch_config: false, path_issue: null })],
        }),
      ),
    )
    await open()
    await button(LEGACY).trigger('click')
    await flushPromises()
    const content = dataText()
    expect(content).toContain('GTT made no launch configs')
    expect(content).not.toContain('GTT asks before it starts an imported launch config')
    // The game has no launch config because the system cannot start v2's paths, which is not a fault of the game.
    expect(content).not.toContain('no launch config:')
  })

  it('says what was left behind: save paths, the SFTP password, images and v2 itself', async () => {
    commands.legacyImportViaPicker.mockResolvedValue(
      done(
        legacySummary({
          backup_configs_added: 4,
          backup_configs_already_set: 2,
          backup_configs_dropped: [
            { index: 3, name: 'Hades', reason: 'home' },
            { index: 5, name: null, reason: 'windows_path' },
          ],
          remote_password_left_behind: true,
        }),
      ),
    )
    await open()
    await button(LEGACY).trigger('click')
    await flushPromises()
    const content = dataText()
    expect(content).toContain(
      '4 games got save backup settings from the save folders of v2. Where v2 copied saves to an SFTP server after a session, GTT now takes a local snapshot after a session instead.',
    )
    expect(content).toContain('2 games had save backup settings in GTT already, and kept them.')
    expect(content).toContain(
      'The save backup settings of Hades were left out, because its save folder is your home folder, or a folder that holds it.',
    )
    expect(content).toContain(
      'The save backup settings of Entry 6 (no usable name) were left out, because its save folder is a Windows path, which cannot be used on this system.',
    )
    expect(content).not.toContain('later version')
    expect(content).toContain(
      'v2 stored an SFTP password in its settings.json. GTT did not import it and does not change that file, so the password is still there.',
    )
    expect(content).toContain('The icons and hero images of v2 are not imported.')
    expect(content).toContain('Version 2 has no installer: delete its folder')
    expect(content).not.toContain('uninstall')
  })

  it('does not mention save paths or an SFTP password that were not there', async () => {
    commands.legacyImportViaPicker.mockResolvedValue(done())
    await open()
    await button(LEGACY).trigger('click')
    await flushPromises()
    expect(dataText()).not.toContain('save folder')
    expect(dataText()).not.toContain('SFTP')
  })

  it('shows the settings and themes that were imported, and what was not', async () => {
    commands.legacyImportViaPicker.mockResolvedValue(
      done(
        legacySummary({
          settings_imported: ['ui.layout', 'assets.prefer_sgdb'],
          settings_skipped: [
            { key: 'Start with System', reason: 'picked_folder' },
            { key: 'Display Type', reason: 'invalid_value' },
          ],
          themes_imported: ['Night', 'Dark (v2)'],
          themes_skipped: [
            { index: 0, name: 'Dawn', reason: 'name_taken' },
            { index: 3, name: null, reason: 'no_colors' },
          ],
          theme_colors_repaired: 2,
          pinned_theme: 't1',
        }),
      ),
    )
    await open()
    await button(LEGACY).trigger('click')
    await flushPromises()
    const content = dataText()
    expect(content).toContain('2 settings imported: ui.layout, assets.prefer_sgdb.')
    expect(content).toContain(
      '“Start with System” was not imported: it is a choice about one PC, and the files came from a folder that you picked.',
    )
    expect(content).toContain('“Display Type” was not imported: the value is not valid.')
    expect(content).toContain('2 themes imported: Night, Dark (v2).')
    expect(content).toContain('Dawn was not imported: a theme with this name exists already.')
    expect(content).toContain('Theme 4 was not imported: it has no colors.')
    expect(content).toContain(
      '2 colors in the themes could not be read, and took the built-in value.',
    )
    expect(content).toContain('Your theme of v2 is now the theme in use.')
  })

  it.each([
    ['missing', 'The folder has no settings.json, so GTT imported no settings and no themes.'],
    [
      'unsupported',
      'settings.json is not in the format of Gameplay Time Tracker 2.0.0, so GTT imported no settings and no themes.',
    ],
    ['damaged', 'settings.json is damaged, so GTT imported no settings and no themes.'],
    ['too_large', 'settings.json is too large, so GTT imported no settings and no themes.'],
    ['unreadable', 'GTT could not read settings.json, so it imported no settings and no themes.'],
  ] as const)(
    'explains a settings.json that is %s, and still shows the games',
    async (status, why) => {
      commands.legacyImportViaPicker.mockResolvedValue(
        done(legacySummary({ settings_status: status })),
      )
      await open()
      await button(LEGACY).trigger('click')
      await flushPromises()
      expect(dataText()).toContain(why)
      expect(statuses()).toEqual(['Imported 1 game, with 12 h 5 m of playtime in all.'])
    },
  )

  it.each([
    ['imported', 'Your SteamGridDB key was imported.'],
    [
      'key_exists',
      'You have saved a SteamGridDB key in GTT already, so GTT kept it and did not import the key of v2.',
    ],
    ['refused', 'The SteamGridDB key of v2 is not a valid key, so GTT did not import it.'],
    ['failed', 'GTT could not save the SteamGridDB key of v2 in the system credential store.'],
  ] as const)('says what happened to the SteamGridDB key: %s', async (outcome, why) => {
    commands.legacyImportViaPicker.mockResolvedValue(done(legacySummary({ sgdb_key: outcome })))
    await open()
    await button(LEGACY).trigger('click')
    await flushPromises()
    expect(dataText()).toContain(why)
  })

  it('does not mention a SteamGridDB key that v2 did not have', async () => {
    commands.legacyImportViaPicker.mockResolvedValue(done())
    await open()
    await button(LEGACY).trigger('click')
    await flushPromises()
    expect(dataText()).not.toContain('SteamGridDB key')
  })

  it.each([
    ['deleted', 'You deleted the shortcut that starts Gameplay Time Tracker 2 at login.'],
    ['kept', 'You kept the shortcut that starts Gameplay Time Tracker 2 at login.'],
    ['failed', 'GTT could not delete the shortcut that starts Gameplay Time Tracker 2 at login.'],
  ] as const)('says what happened to the Startup shortcut: %s', async (outcome, why) => {
    commands.legacyImportViaPicker.mockResolvedValue(done(legacySummary(), outcome))
    await open()
    await button(LEGACY).trigger('click')
    await flushPromises()
    expect(dataText()).toContain(why)
  })

  it('says nothing about a Startup shortcut that is not there', async () => {
    commands.legacyImportViaPicker.mockResolvedValue(done())
    await open()
    await button(LEGACY).trigger('click')
    await flushPromises()
    expect(dataText()).not.toContain('shortcut that starts')
  })

  it('shows names from the files as text, never as markup', async () => {
    const hostile = '<img src=x onerror=alert(1)>'
    commands.legacyImportViaPicker.mockResolvedValue(
      done(
        legacySummary({
          games: [importedGame({ name: hostile })],
          skipped: [{ index: 1, name: hostile, reason: 'same_program' }],
          themes_imported: [hostile],
          themes_skipped: [{ index: 0, name: hostile, reason: 'name_taken' }],
          settings_skipped: [{ key: hostile, reason: 'invalid_value' }],
        }),
      ),
    )
    await open()
    await button(LEGACY).trigger('click')
    await flushPromises()
    expect(section().querySelector('img')).toBeNull()
    expect(dataText()).toContain(hostile)
    expect(section().querySelectorAll('a')).toHaveLength(0)
  })

  it('loads the games and the settings again after an import', async () => {
    commands.legacyImportViaPicker.mockResolvedValue(done())
    await open()
    const games = commands.gamesList.mock.calls.length
    const settings = commands.settingsGetAll.mock.calls.length
    await button(LEGACY).trigger('click')
    await flushPromises()
    expect(commands.gamesList.mock.calls.length).toBeGreaterThan(games)
    expect(commands.settingsGetAll.mock.calls.length).toBeGreaterThan(settings)
  })

  it('shows the unsupported version message, with the release page as text', async () => {
    const url = 'https://example.test/releases/tag/v2.0.0'
    commands.legacyImportViaPicker.mockResolvedValue(
      fail('legacy.unsupported_version', 'not v2.0.0', { release_url: url }),
    )
    await open()
    await button(LEGACY).trigger('click')
    await flushPromises()
    // The message and the address are two paragraphs of one alert.
    const paragraphs = [...document.querySelectorAll('[role="alert"] p')].map((p) =>
      (p.textContent ?? '').trim(),
    )
    expect(paragraphs).toEqual([
      'This data was not created by Gameplay Time Tracker 2.0.0. Download v2.0.0 from the releases page, open it once so it converts your data, then run the import again.',
      `Release page: ${url}`,
    ])
    // The window may not navigate: the address is text, not a link. A button opens the page through Rust.
    expect(section().querySelectorAll('a')).toHaveLength(0)
    expect(section().querySelector('[role="alert"] code')?.textContent).toBe(url)
    expect(dataText()).not.toContain('finished')
    expect(hasButton('Open the release page', section())).toBe(true)
  })

  it('opens the release page with the link ID only', async () => {
    commands.legacyImportViaPicker.mockResolvedValue(
      fail('legacy.unsupported_version', 'not v2.0.0', { release_url: 'https://example.test/x' }),
    )
    commands.linksOpen.mockResolvedValue(ok(true))
    await open()
    await button(LEGACY).trigger('click')
    await flushPromises()
    await button('Open the release page').trigger('click')
    await flushPromises()
    expect(commands.linksOpen).toHaveBeenCalledTimes(1)
    expect(commands.linksOpen).toHaveBeenCalledWith('release_v2')
    // The error stays.
    expect(alerts()[0]).toContain('This data was not created by Gameplay Time Tracker 2.0.0.')
  })

  it('opens the import guide with its link ID only', async () => {
    commands.linksOpen.mockResolvedValue(ok(true))
    await open()
    await button('Read the import guide').trigger('click')
    await flushPromises()
    expect(commands.linksOpen).toHaveBeenCalledTimes(1)
    expect(commands.linksOpen).toHaveBeenCalledWith('import_guide')
    expect(section().querySelectorAll('a')).toHaveLength(0)
  })

  it('says so when the browser cannot be opened, and shows no address in that text', async () => {
    commands.legacyImportViaPicker.mockResolvedValue(
      fail('legacy.unsupported_version', 'not v2.0.0', { release_url: 'https://example.test/x' }),
    )
    commands.linksOpen.mockResolvedValue(fail('links.open_failed', 'core text'))
    await open()
    await button(LEGACY).trigger('click')
    await flushPromises()
    await button('Open the release page').trigger('click')
    await flushPromises()
    expect(dataText()).toContain('GTT could not open the page in a web browser.')
    expect(dataText()).not.toContain('core text')
    expect(button('Open the release page').attributes('disabled')).toBeUndefined()
  })

  it('shows nothing more when the rate limit drops the call', async () => {
    commands.legacyImportViaPicker.mockResolvedValue(
      fail('legacy.unsupported_version', 'not v2.0.0', { release_url: 'https://example.test/x' }),
    )
    commands.linksOpen.mockResolvedValue(ok(false))
    await open()
    await button(LEGACY).trigger('click')
    await flushPromises()
    const before = dataText()
    await button('Open the release page').trigger('click')
    await flushPromises()
    expect(dataText()).toBe(before)
  })

  it('shows the unsupported version message without an address when the details are not one', async () => {
    commands.legacyImportViaPicker.mockResolvedValue(
      fail('legacy.unsupported_version', 'not v2.0.0', { release_url: 'javascript:alert(1)' }),
    )
    await open()
    await button(LEGACY).trigger('click')
    await flushPromises()
    const paragraphs = [...section().querySelectorAll('[role="alert"] p')].map((p) =>
      (p.textContent ?? '').trim(),
    )
    expect(paragraphs).toEqual([
      'This data was not created by Gameplay Time Tracker 2.0.0. Download v2.0.0 from the releases page, open it once so it converts your data, then run the import again.',
    ])
    // The button still opens the release page: its address comes from Rust, not from the details.
    expect(hasButton('Open the release page', section())).toBe(true)
    expect(dataText()).not.toContain('javascript')
  })

  it.each([
    [
      'legacy.not_found',
      'That folder has no data.json. Choose the folder that holds the data.json and settings.json of Gameplay Time Tracker 2.',
    ],
    [
      'legacy.file_rejected',
      'data.json is not a regular file (it may be a link or a folder), so GTT did not read it.',
    ],
    ['legacy.too_large', 'data.json is too large to import, so GTT imported nothing.'],
    ['legacy.damaged', 'data.json is damaged: it is not valid JSON. GTT imported nothing.'],
    [
      'transfer.backup_failed',
      'GTT could not make a backup of its database first, so it imported nothing. Your data is unchanged.',
    ],
    [
      'validation.invalid',
      'That folder cannot be used. The path of the folder is not an absolute path',
    ],
    ['internal.io', 'The data could not be imported. A file could not be read or written'],
  ])('shows %s in plain words', async (code, expected) => {
    const messages: Record<string, string> = {
      'validation.invalid': 'The path of the folder is not an absolute path',
      'internal.io': 'A file could not be read or written',
    }
    commands.legacyImportViaPicker.mockResolvedValue(fail(code, messages[code] ?? 'core text'))
    await open()
    await button(LEGACY).trigger('click')
    await flushPromises()
    expect(alerts()).toEqual([expected])
    expect(dataText()).not.toContain('finished')
    expect(button(LEGACY).attributes('disabled')).toBeUndefined()
  })

  it('disables the buttons while it runs, and starts it only once', async () => {
    const pending = deferred()
    commands.legacyImportViaPicker.mockReturnValue(pending.promise)
    await open()
    void button(LEGACY).trigger('click')
    void button(LEGACY).trigger('click')
    await flushPromises()
    expect(commands.legacyImportViaPicker).toHaveBeenCalledTimes(1)
    expect(disabledButtons()).toEqual([true, true, true])
    pending.resolve(ok(null))
    await flushPromises()
    expect(button(LEGACY).attributes('disabled')).toBeUndefined()
    expect(document.activeElement).toBe(button(LEGACY).element)
  })

  it('replaces the last result when another action runs', async () => {
    commands.legacyImportViaPicker.mockResolvedValueOnce(done())
    commands.transferExportViaPicker.mockResolvedValue(ok(true))
    await open()
    await button(LEGACY).trigger('click')
    await flushPromises()
    expect(dataText()).toContain('finished')
    await button(EXPORT).trigger('click')
    await flushPromises()
    expect(dataText()).not.toContain('finished')
    expect(statuses()).toEqual(['Exported your data to the file that you chose.'])
  })
})
