import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import {
  section,
  sectionAlerts,
  sectionButton,
  hasSectionButton,
  sectionText,
  isDisabled,
  progressEvent,
  openGame,
} from '../test/backups'
import { commands, emit, fail, listenerCount, ok, resetCore } from '../test/core'
import { deferred } from '../test/deferred'
import { alerts } from '../test/dom'
import { backupConfig, detail, snapshot } from '../test/fixtures'
import { useTimeZone } from '../test/timezone'

vi.mock('../bindings', () => import('../test/core'))

useTimeZone('America/New_York')

let app: Awaited<ReturnType<typeof openGame>>
beforeEach(() => {
  resetCore()
})
afterEach(() => {
  app?.wrapper.unmount()
  resetStores()
})

const CHOOSE = 'Choose folder…'
const CHANGE = 'Change folder…'
const STOP = 'Stop backing up'

describe('the section', () => {
  it('sits after the sessions and before the process matchers', async () => {
    app = await openGame(null)
    const headings = [...document.querySelectorAll('h2')].map((h) => h.textContent)
    const at = headings.indexOf('Save backups')
    expect(at).toBeGreaterThan(-1)
    expect(headings[at - 1]).toBe('Sessions')
    expect(headings[at + 1]).toBe('Process matchers')
  })

  it('loads the config and the snapshots of this game', async () => {
    app = await openGame(null)
    expect(commands.backupsConfigGet).toHaveBeenCalledWith('g1')
    expect(commands.backupsSnapshotsList).toHaveBeenCalledWith('g1')
  })

  it('shows a message while it loads', async () => {
    const pending = deferred<unknown>()
    commands.backupsConfigGet.mockReturnValue(pending.promise)
    commands.gamesGet.mockResolvedValue(ok(detail()))
    app = await mountApp('/games/g1')
    expect(sectionText()).toContain('Loading the save backups…')
    pending.resolve(ok(null))
    await flushPromises()
    expect(sectionText()).not.toContain('Loading the save backups…')
  })

  it('shows a load error with Try again, and loads again', async () => {
    commands.backupsConfigGet.mockResolvedValue(fail('internal.database', 'Database error'))
    commands.gamesGet.mockResolvedValue(ok(detail()))
    app = await mountApp('/games/g1')
    await flushPromises()
    expect(sectionAlerts()[0]).toContain('The save backups could not be loaded. Database error')
    commands.backupsConfigGet.mockResolvedValue(ok(backupConfig()))
    await sectionButton('Try again').trigger('click')
    await flushPromises()
    expect(sectionAlerts()).toEqual([])
    expect(sectionText()).toContain('/saves/Hades')
  })
})

describe('a game with no save folder', () => {
  it('says what the section does, and offers Choose folder…', async () => {
    app = await openGame(null)
    expect(sectionText()).toContain('Back up the save files of this game')
    expect(sectionButton(CHOOSE)).toBeDefined()
    // Nothing else: no settings, no Back up now.
    expect(hasSectionButton('Back up now')).toBe(false)
    expect(hasSectionButton('Save settings')).toBe(false)
    expect(hasSectionButton(CHANGE)).toBe(false)
    expect(sectionAlerts()).toEqual([])
  })

  it('opens the picker through the core and sends only the game id', async () => {
    commands.backupsConfigSetSavePathViaPicker.mockResolvedValue(
      ok(backupConfig({ save_path: '/saves/Chosen' })),
    )
    app = await openGame(null)
    await sectionButton(CHOOSE).trigger('click')
    await flushPromises()
    expect(commands.backupsConfigSetSavePathViaPicker).toHaveBeenCalledTimes(1)
    expect(commands.backupsConfigSetSavePathViaPicker).toHaveBeenCalledWith('g1')
    expect(sectionText()).toContain('/saves/Chosen')
    expect(hasSectionButton(CHOOSE)).toBe(false)
    // The picker button is gone, so the focus goes to its successor.
    expect(document.activeElement).toBe(sectionButton(CHANGE).element)
  })

  it('shows nothing when the user closes the picker (null)', async () => {
    commands.backupsConfigSetSavePathViaPicker.mockResolvedValue(ok(null))
    app = await openGame(null)
    await sectionButton(CHOOSE).trigger('click')
    await flushPromises()
    expect(sectionAlerts()).toEqual([])
    expect(sectionText()).toContain('Back up the save files of this game')
    expect(isDisabled(sectionButton(CHOOSE))).toBe(false)
    expect(document.activeElement).toBe(sectionButton(CHOOSE).element)
  })

  it('disables the button while the picker is open, and a second click does nothing', async () => {
    const pending = deferred<unknown>()
    commands.backupsConfigSetSavePathViaPicker.mockReturnValue(pending.promise)
    app = await openGame(null)
    await sectionButton(CHOOSE).trigger('click')
    expect(isDisabled(sectionButton(CHOOSE))).toBe(true)
    await sectionButton(CHOOSE).trigger('click')
    expect(commands.backupsConfigSetSavePathViaPicker).toHaveBeenCalledTimes(1)
    pending.resolve(ok(null))
    await flushPromises()
    expect(isDisabled(sectionButton(CHOOSE))).toBe(false)
  })

  it.each([
    ['root', 'drive or file-system root'],
    ['home', 'your home folder'],
    ['user_folder', 'Documents or Downloads'],
    ['system_folder', 'system folder'],
    ['shared_folder', 'Many programs share this folder'],
    ['wine_prefix', 'Wine prefix'],
    ['gtt_data', "GTT's own data folder"],
  ])('explains a folder that is refused for the reason %s', async (reason, words) => {
    commands.backupsConfigSetSavePathViaPicker.mockResolvedValue(
      fail('backups.save_path_rejected', 'core words', { reason }),
    )
    app = await openGame(null)
    await sectionButton(CHOOSE).trigger('click')
    await flushPromises()
    expect(sectionAlerts()).toHaveLength(1)
    expect(sectionAlerts()[0]).toContain(words)
    expect(sectionAlerts()[0]).not.toContain('core words')
    // The user can choose another folder.
    expect(isDisabled(sectionButton(CHOOSE))).toBe(false)
  })

  it('shows the message of the core for a folder that is a link (validation.invalid)', async () => {
    commands.backupsConfigSetSavePathViaPicker.mockResolvedValue(
      fail('validation.invalid', 'The folder is a link: pick the folder it points to', {
        field: 'save_path',
      }),
    )
    app = await openGame(null)
    await sectionButton(CHOOSE).trigger('click')
    await flushPromises()
    expect(sectionAlerts()).toEqual(['The folder is a link: pick the folder it points to.'])
  })

  it('shows another failure with a lead-in', async () => {
    commands.backupsConfigSetSavePathViaPicker.mockResolvedValue(
      fail('internal.database', 'Database error'),
    )
    app = await openGame(null)
    await sectionButton(CHOOSE).trigger('click')
    await flushPromises()
    expect(sectionAlerts()).toEqual(['The save folder could not be set. Database error'])
  })

  it('still lists the snapshots of an earlier config, with no Restore…', async () => {
    app = await openGame(null, [snapshot()])
    expect(sectionText()).toContain('12 files')
    expect(hasSectionButton(/^Delete…/)).toBe(true)
    expect(hasSectionButton(/^Restore…/)).toBe(false)
    expect(sectionText()).toContain('Choose one again to restore these snapshots')
  })
})

describe('a game with a save folder', () => {
  it('shows the save folder as text, with Change folder… and Stop backing up', async () => {
    app = await openGame(backupConfig({ save_path: '/saves/<b>Hades</b>' }))
    const folder = section().querySelector('.folder code')
    expect(folder?.textContent).toBe('/saves/<b>Hades</b>')
    expect(section().querySelector('b')).toBeNull()
    expect(sectionButton(CHANGE)).toBeDefined()
    expect(sectionButton(STOP)).toBeDefined()
    expect(sectionText()).toContain('Its snapshots stay.')
    expect(hasSectionButton(CHOOSE)).toBe(false)
  })

  it('changes the folder with the same command, and shows the new one', async () => {
    commands.backupsConfigSetSavePathViaPicker.mockResolvedValue(
      ok(backupConfig({ save_path: '/saves/Other' })),
    )
    app = await openGame()
    await sectionButton(CHANGE).trigger('click')
    await flushPromises()
    expect(commands.backupsConfigSetSavePathViaPicker).toHaveBeenCalledWith('g1')
    expect(sectionText()).toContain('/saves/Other')
    expect(sectionText()).not.toContain('/saves/Hades')
    expect(document.activeElement).toBe(sectionButton(CHANGE).element)
  })

  it('keeps the folder when the user closes the picker or it refuses', async () => {
    commands.backupsConfigSetSavePathViaPicker.mockResolvedValueOnce(ok(null))
    app = await openGame()
    await sectionButton(CHANGE).trigger('click')
    await flushPromises()
    expect(sectionText()).toContain('/saves/Hades')
    expect(sectionAlerts()).toEqual([])

    commands.backupsConfigSetSavePathViaPicker.mockResolvedValueOnce(
      fail('backups.save_path_rejected', 'x', { reason: 'home' }),
    )
    await sectionButton(CHANGE).trigger('click')
    await flushPromises()
    expect(sectionText()).toContain('/saves/Hades')
    expect(sectionAlerts()[0]).toContain('your home folder')
  })

  it('stops backing up through backups_config_clear, and the snapshots stay', async () => {
    commands.backupsConfigClear.mockResolvedValue(ok(null))
    app = await openGame(backupConfig(), [snapshot()])
    commands.backupsConfigGet.mockResolvedValue(ok(null))
    await sectionButton(STOP).trigger('click')
    await flushPromises()
    expect(commands.backupsConfigClear).toHaveBeenCalledTimes(1)
    expect(commands.backupsConfigClear).toHaveBeenCalledWith('g1')
    expect(hasSectionButton(CHOOSE)).toBe(true)
    expect(hasSectionButton('Save settings')).toBe(false)
    expect(sectionText()).toContain('12 files') // The snapshot is still listed.
    expect(document.activeElement).toBe(sectionButton(CHOOSE).element)
  })

  it('shows a failure to stop, and keeps the config', async () => {
    commands.backupsConfigClear.mockResolvedValue(fail('internal.database', 'Database error'))
    app = await openGame()
    await sectionButton(STOP).trigger('click')
    await flushPromises()
    expect(sectionAlerts()).toEqual(['The save backups could not be stopped. Database error'])
    expect(sectionText()).toContain('/saves/Hades')
  })

  it('does not send a path in any command of the section', async () => {
    commands.backupsConfigSetSavePathViaPicker.mockResolvedValue(ok(backupConfig()))
    app = await openGame()
    await sectionButton(CHANGE).trigger('click')
    await flushPromises()
    for (const command of [
      commands.backupsConfigGet,
      commands.backupsConfigSetSavePathViaPicker,
      commands.backupsSnapshotsList,
    ]) {
      for (const call of command.mock.calls) expect(call).toEqual(['g1'])
    }
  })
})

describe('the section follows the core', () => {
  it('loads again when backups-changed names this game', async () => {
    app = await openGame(backupConfig(), [])
    expect(sectionText()).toContain('No snapshots yet')
    commands.backupsSnapshotsList.mockResolvedValue(ok([snapshot({ note: 'before the boss' })]))
    emit('backups-changed', { game_id: 'g1' })
    await flushPromises()
    expect(sectionText()).toContain('before the boss')
  })

  it('does not load again for another game', async () => {
    app = await openGame()
    commands.backupsConfigGet.mockClear()
    commands.backupsSnapshotsList.mockClear()
    emit('backups-changed', { game_id: 'other' })
    await flushPromises()
    expect(commands.backupsConfigGet).not.toHaveBeenCalled()
    expect(commands.backupsSnapshotsList).not.toHaveBeenCalled()
  })

  it('follows a config that changed elsewhere, also to none', async () => {
    app = await openGame()
    commands.backupsConfigGet.mockResolvedValue(ok(backupConfig({ save_path: '/saves/Moved' })))
    emit('backups-changed', { game_id: 'g1' })
    await flushPromises()
    expect(sectionText()).toContain('/saves/Moved')
    commands.backupsConfigGet.mockResolvedValue(ok(null))
    emit('backups-changed', { game_id: 'g1' })
    await flushPromises()
    expect(hasSectionButton(CHOOSE)).toBe(true)
  })

  it('loads again on core-resync', async () => {
    app = await openGame()
    commands.backupsSnapshotsList.mockResolvedValue(ok([snapshot({ note: 'after a resync' })]))
    emit('core-resync')
    await flushPromises()
    expect(sectionText()).toContain('after a resync')
  })

  it('keeps showing what it has when a refresh fails', async () => {
    app = await openGame(backupConfig(), [snapshot({ note: 'still here' })])
    commands.backupsSnapshotsList.mockResolvedValue(fail('internal.io', 'File system error'))
    emit('backups-changed', { game_id: 'g1' })
    await flushPromises()
    expect(sectionText()).toContain('still here')
    expect(alerts()).toEqual([])
  })

  it('stops listening when the page closes', async () => {
    app = await openGame()
    expect(listenerCount('backups-changed')).toBeGreaterThan(0)
    expect(listenerCount('backup-progress')).toBeGreaterThan(0)
    app.wrapper.unmount()
    expect(listenerCount('backups-changed')).toBe(0)
    expect(listenerCount('backup-progress')).toBe(0)
  })
})

describe('the buttons while an operation of this game runs', () => {
  const LOCKED = [CHANGE, STOP, 'Back up now', 'Save settings', /^Restore…/, /^Delete…/]
  /** Whether each of these buttons is disabled, in the order of the list. */
  const locked = (): boolean[] => LOCKED.map((name) => isDisabled(sectionButton(name)))

  it('are disabled from the first progress event to the last one', async () => {
    app = await openGame(backupConfig(), [snapshot()])
    expect(locked()).toEqual(LOCKED.map(() => false))

    // An auto snapshot that the core started: the page learns from the event.
    emit('backup-progress', progressEvent())
    await flushPromises()
    expect(locked()).toEqual(LOCKED.map(() => true))
    // Reading is still possible.
    expect(isDisabled(sectionButton(/^Files/))).toBe(false)

    emit('backup-progress', progressEvent({ finished: true }))
    await flushPromises()
    expect(locked()).toEqual(LOCKED.map(() => false))
  })

  it('are disabled by a restore of this game as well', async () => {
    app = await openGame(backupConfig(), [snapshot()])
    emit('backup-progress', progressEvent({ operation: 'restore' }))
    await flushPromises()
    expect(isDisabled(sectionButton('Back up now'))).toBe(true)
  })

  it('ignore the progress of another game, and of a garbage collection or a move', async () => {
    app = await openGame(backupConfig(), [snapshot()])
    emit('backup-progress', progressEvent({ game_id: 'other' }))
    emit('backup-progress', progressEvent({ game_id: null, operation: 'gc' }))
    emit('backup-progress', progressEvent({ game_id: null, operation: 'move' }))
    await flushPromises()
    expect(isDisabled(sectionButton('Back up now'))).toBe(false)
  })

  it('are enabled again after core-resync, in case the last event was missed', async () => {
    app = await openGame(backupConfig(), [snapshot()])
    emit('backup-progress', progressEvent())
    await flushPromises()
    expect(isDisabled(sectionButton('Back up now'))).toBe(true)
    emit('core-resync')
    await flushPromises()
    expect(isDisabled(sectionButton('Back up now'))).toBe(false)
  })
})
