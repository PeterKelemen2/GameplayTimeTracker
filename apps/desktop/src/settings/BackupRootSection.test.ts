import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import { progressEvent } from '../test/backups'
import { commands, emit, fail, listenerCount, ok, resetCore } from '../test/core'
import { deferred } from '../test/deferred'
import { alerts, button, hasButton, text } from '../test/dom'

vi.mock('../bindings', () => import('../test/core'))

const CHANGE = 'Change folder…'

let app: Awaited<ReturnType<typeof mountApp>>

const root = (overrides: Record<string, unknown> = {}) => ({
  path: '<data>/backups',
  is_default: true,
  available: true,
  ...overrides,
})

async function open(): Promise<void> {
  app = await mountApp('/settings')
  await flushPromises()
}

beforeEach(() => {
  resetCore()
  commands.backupsRootGet.mockResolvedValue(ok(root()))
  commands.backupsRootChangeViaPicker.mockResolvedValue(ok(null))
})
afterEach(() => {
  app.wrapper.unmount()
  resetStores()
})

/** The Save backups section, so a test does not read another section by mistake. */
function section(): HTMLElement {
  const found = document.querySelector<HTMLElement>('[aria-labelledby="settings-backups"]')
  if (!found) throw new Error('no Save backups section')
  return found
}
const sectionText = (): string => text(section())
const sectionAlerts = (): string[] => alerts(section())
const statuses = (): string[] =>
  [...section().querySelectorAll('[role="status"]')].map((s) =>
    (s.textContent ?? '').replace(/\s+/g, ' ').trim(),
  )

describe('the Save backups section', () => {
  it('sits after the Cloud section and before Updates', async () => {
    await open()
    const headings = [...document.querySelectorAll('h2')].map((h) => h.textContent)
    const at = headings.indexOf('Save backups')
    expect(headings[at - 1]).toBe('Cloud')
    expect(headings[at - 2]).toBe('Data')
    expect(headings[at + 1]).toBe('Updates')
  })

  it('shows the default backups folder', async () => {
    await open()
    expect(commands.backupsRootGet).toHaveBeenCalledTimes(1)
    expect(section().querySelector('.folder code')?.textContent).toBe('<data>/backups')
    expect(sectionText()).toContain('Default folder')
    expect(sectionAlerts()).toEqual([])
  })

  it('shows a folder that the user chose, as text', async () => {
    commands.backupsRootGet.mockResolvedValue(
      ok(root({ path: '/mnt/<b>drive</b>/backups', is_default: false })),
    )
    await open()
    expect(section().querySelector('.folder code')?.textContent).toBe('/mnt/<b>drive</b>/backups')
    expect(section().querySelector('b')).toBeNull()
    expect(sectionText()).toContain('Chosen folder')
    expect(sectionText()).not.toContain('Default folder')
  })

  it('warns when the chosen folder is missing, for example an unplugged drive', async () => {
    commands.backupsRootGet.mockResolvedValue(ok(root({ is_default: false, available: false })))
    await open()
    expect(sectionAlerts()).toEqual([
      'This folder is not available. Connect its drive. Until then, backups and restores fail.',
    ])
  })

  it('says that database backups stay next to the database', async () => {
    await open()
    expect(sectionText()).toContain(
      'Database backups are another thing: they stay next to the database, and a new folder here does not move them.',
    )
  })

  it('says what Change folder… does: a dialog, a copy, free space, and the old files', async () => {
    await open()
    const content = sectionText()
    expect(content).toContain('A system dialog asks you to confirm')
    expect(content).toContain('copies every backup to the new folder')
    expect(content).toContain('free space for a second copy')
    expect(content).toContain('The old files are deleted after the copy')
  })

  it('shows a load error with Try again', async () => {
    commands.backupsRootGet.mockResolvedValue(fail('internal.database', 'Database error'))
    await open()
    expect(sectionAlerts()[0]).toContain('The backups folder could not be loaded. Database error')
    commands.backupsRootGet.mockResolvedValue(ok(root()))
    await button('Try again', section()).trigger('click')
    await flushPromises()
    expect(sectionAlerts()).toEqual([])
    expect(sectionText()).toContain('Default folder')
  })

  it('loads again on core-resync', async () => {
    await open()
    commands.backupsRootGet.mockResolvedValue(
      ok(root({ path: '/mnt/drive/backups', is_default: false })),
    )
    emit('core-resync')
    await flushPromises()
    expect(sectionText()).toContain('/mnt/drive/backups')
  })

  it('stops listening when the page closes', async () => {
    await open()
    const before = listenerCount('core-resync')
    expect(listenerCount('backup-progress')).toBe(1)
    app.wrapper.unmount()
    // The stores keep listening until they are reset. The section's own listeners are gone.
    expect(listenerCount('core-resync')).toBeLessThan(before)
    expect(listenerCount('backup-progress')).toBe(0)
  })
})

describe('Change folder…', () => {
  it('opens the picker through the core and sends nothing', async () => {
    await open()
    await button(CHANGE, section()).trigger('click')
    await flushPromises()
    expect(commands.backupsRootChangeViaPicker).toHaveBeenCalledTimes(1)
    expect(commands.backupsRootChangeViaPicker).toHaveBeenCalledWith()
  })

  it('shows nothing when the user closes the picker (null) or declines', async () => {
    await open()
    await button(CHANGE, section()).trigger('click')
    await flushPromises()
    expect(sectionAlerts()).toEqual([])
    expect(statuses()).toEqual([])
    expect(sectionText()).toContain('Default folder')

    commands.backupsRootChangeViaPicker.mockResolvedValue(ok({ outcome: 'declined' }))
    await button(CHANGE, section()).trigger('click')
    await flushPromises()
    expect(sectionAlerts()).toEqual([])
    expect(statuses()).toEqual([])
    expect(sectionText()).toContain('Default folder')
  })

  it('shows the new folder after the move', async () => {
    commands.backupsRootChangeViaPicker.mockResolvedValue(
      ok({
        outcome: 'moved',
        root: root({ path: '/mnt/drive/backups', is_default: false }),
        left_behind: 0,
      }),
    )
    await open()
    await button(CHANGE, section()).trigger('click')
    await flushPromises()
    expect(section().querySelector('.folder code')?.textContent).toBe('/mnt/drive/backups')
    expect(sectionText()).toContain('Chosen folder')
    expect(statuses()).toEqual(['The save backups are now in the new folder.'])
    expect(sectionAlerts()).toEqual([])
    expect(document.activeElement).toBe(button(CHANGE, section()).element)
  })

  it('says how many old files could not be deleted', async () => {
    commands.backupsRootChangeViaPicker.mockResolvedValue(
      ok({ outcome: 'moved', root: root({ is_default: false, path: '/x' }), left_behind: 2 }),
    )
    await open()
    await button(CHANGE, section()).trigger('click')
    await flushPromises()
    expect(statuses()[0]).toContain(
      '2 files in the old folder could not be deleted. GTT does not use them any more.',
    )
    commands.backupsRootChangeViaPicker.mockResolvedValue(
      ok({ outcome: 'moved', root: root(), left_behind: 1 }),
    )
    await button(CHANGE, section()).trigger('click')
    await flushPromises()
    expect(statuses()[0]).toContain(
      '1 file in the old folder could not be deleted. GTT does not use it any more.',
    )
  })

  it('moves back to the default folder', async () => {
    commands.backupsRootGet.mockResolvedValue(ok(root({ path: '/mnt/drive', is_default: false })))
    commands.backupsRootChangeViaPicker.mockResolvedValue(
      ok({ outcome: 'moved', root: root(), left_behind: 0 }),
    )
    await open()
    await button(CHANGE, section()).trigger('click')
    await flushPromises()
    expect(sectionText()).toContain('Default folder')
  })

  it('disables the button while the dialogs are open, and a second click does nothing', async () => {
    const pending = deferred<unknown>()
    commands.backupsRootChangeViaPicker.mockReturnValue(pending.promise)
    await open()
    await button(CHANGE, section()).trigger('click')
    expect(button(CHANGE, section()).attributes('disabled')).toBeDefined()
    await button(CHANGE, section()).trigger('click')
    expect(commands.backupsRootChangeViaPicker).toHaveBeenCalledTimes(1)
    pending.resolve(ok(null))
    await flushPromises()
    expect(button(CHANGE, section()).attributes('disabled')).toBeUndefined()
    expect(document.activeElement).toBe(button(CHANGE, section()).element)
  })

  it('removes an earlier result when it starts again', async () => {
    commands.backupsRootChangeViaPicker.mockResolvedValueOnce(
      fail('backups.root_rejected', 'x', { reason: 'link' }),
    )
    await open()
    await button(CHANGE, section()).trigger('click')
    await flushPromises()
    expect(sectionAlerts()).toHaveLength(1)
    await button(CHANGE, section()).trigger('click')
    await flushPromises()
    expect(sectionAlerts()).toEqual([])
  })
})

describe('the progress of a move', () => {
  it('shows backup-progress of the move, and only while it runs', async () => {
    const pending = deferred<unknown>()
    commands.backupsRootChangeViaPicker.mockReturnValue(pending.promise)
    await open()
    expect(section().querySelector('progress')).toBeNull()
    await button(CHANGE, section()).trigger('click')

    emit(
      'backup-progress',
      progressEvent({
        game_id: null,
        operation: 'move',
        done_files: 4,
        total_files: 8,
        done_bytes: 2048,
        total_bytes: 4096,
      }),
    )
    await flushPromises()
    expect(sectionText()).toContain('Moving the backups…')
    expect(sectionText()).toContain('4 of 8 files (2.0 KB of 4.0 KB)')
    expect(section().querySelector('progress')?.getAttribute('value')).toBe('0.5')

    emit('backup-progress', progressEvent({ game_id: null, operation: 'move', finished: true }))
    pending.resolve(
      ok({ outcome: 'moved', root: root({ path: '/x', is_default: false }), left_behind: 0 }),
    )
    await flushPromises()
    expect(section().querySelector('progress')).toBeNull()
  })

  it('ignores the progress of a game and of a garbage collection', async () => {
    const pending = deferred<unknown>()
    commands.backupsRootChangeViaPicker.mockReturnValue(pending.promise)
    await open()
    await button(CHANGE, section()).trigger('click')
    emit('backup-progress', progressEvent({ game_id: 'g1', operation: 'snapshot' }))
    emit('backup-progress', progressEvent({ game_id: null, operation: 'gc' }))
    await flushPromises()
    expect(section().querySelector('progress')).toBeNull()
    pending.resolve(ok(null))
    await flushPromises()
  })
})

describe('a failure', () => {
  it.each([
    ['invalid_path', 'path is not supported'],
    ['not_folder', 'This folder does not exist'],
    ['link', 'This folder is a link'],
    ['root', 'drive or file-system root'],
    ['system_folder', 'A system folder cannot hold'],
    ['blobs_not_empty', 'already has a blobs folder'],
    ['current_root', 'the current backups folder'],
    ['gtt_data', "inside GTT's data folder"],
    ['save_path', 'save folder of a game'],
  ])('a folder refused for %s is explained, and the old folder stays', async (reason, words) => {
    commands.backupsRootChangeViaPicker.mockResolvedValue(
      fail('backups.root_rejected', 'core words', { reason }),
    )
    await open()
    await button(CHANGE, section()).trigger('click')
    await flushPromises()
    expect(sectionAlerts()).toHaveLength(1)
    expect(sectionAlerts()[0]).toContain(words)
    expect(sectionAlerts()[0]).not.toContain('core words')
    expect(sectionText()).toContain('Default folder')
    expect(hasButton(CHANGE, section())).toBe(true)
  })

  it.each([
    ['blob_corrupt', 'damaged or missing'],
    ['database', 'could not save the new folder'],
    ['write_failed', 'The disk may be full'],
    ['stopped', 'closed during the move'],
  ])(
    'a move that stopped for %s says that the current folder stays in use',
    async (reason, words) => {
      commands.backupsRootChangeViaPicker.mockResolvedValue(
        fail('backups.move_failed', 'core words', { reason }),
      )
      await open()
      await button(CHANGE, section()).trigger('click')
      await flushPromises()
      expect(sectionAlerts()[0]).toContain(words)
      expect(sectionAlerts()[0]).toContain('The current folder stays in use.')
    },
  )

  it('a missing current folder says to connect its drive', async () => {
    commands.backupsRootChangeViaPicker.mockResolvedValue(fail('backups.root_unavailable', 'x'))
    await open()
    await button(CHANGE, section()).trigger('click')
    await flushPromises()
    expect(sectionAlerts()).toEqual([
      'The current backups folder is not available. Connect its drive, then try again.',
    ])
  })

  it('loads the folder again, so the page does not show an old state', async () => {
    commands.backupsRootChangeViaPicker.mockResolvedValue(fail('backups.root_unavailable', 'x'))
    await open()
    commands.backupsRootGet.mockResolvedValue(
      ok(root({ path: '/mnt/drive', is_default: false, available: false })),
    )
    await button(CHANGE, section()).trigger('click')
    await flushPromises()
    expect(commands.backupsRootGet).toHaveBeenCalledTimes(2)
    expect(sectionText()).toContain('/mnt/drive')
  })

  it('shows another failure with a lead-in', async () => {
    commands.backupsRootChangeViaPicker.mockResolvedValue(fail('internal.io', 'File system error'))
    await open()
    await button(CHANGE, section()).trigger('click')
    await flushPromises()
    expect(sectionAlerts()[0]).toBe('The backups folder could not be changed. File system error')
  })
})
