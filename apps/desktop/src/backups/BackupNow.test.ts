import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { resetStores } from '../stores'
import {
  isDisabled,
  openGame,
  progressEvent,
  section,
  sectionAlerts,
  sectionButton,
  sectionText,
  statuses,
} from '../test/backups'
import { commands, emit, fail, ok, resetCore } from '../test/core'
import { deferred } from '../test/deferred'
import { field } from '../test/dom'
import { backupConfig, snapshot } from '../test/fixtures'

vi.mock('../bindings', () => import('../test/core'))

let app: Awaited<ReturnType<typeof openGame>>
beforeEach(() => {
  resetCore()
})
afterEach(() => {
  app?.wrapper.unmount()
  resetStores()
})

const NOW = 'Back up now'
const noteBox = () => field('Note (optional)', section()).element as HTMLInputElement

const made = (overrides: Parameters<typeof snapshot>[0] = {}, skipped: unknown[] = []) =>
  ok({ snapshot: snapshot(overrides), skipped })

const backUp = async () => {
  await sectionButton(NOW).trigger('click')
  await flushPromises()
}

describe('Back up now', () => {
  it('makes a manual snapshot with no note', async () => {
    commands.backupsSnapshotCreate.mockResolvedValue(made())
    app = await openGame()
    await backUp()
    expect(commands.backupsSnapshotCreate).toHaveBeenCalledTimes(1)
    expect(commands.backupsSnapshotCreate).toHaveBeenCalledWith('g1', null)
  })

  it('sends the note without the blanks around it, and clears the box', async () => {
    commands.backupsSnapshotCreate.mockResolvedValue(made({ note: 'before the boss' }))
    app = await openGame()
    await field('Note (optional)', section()).setValue('  before the boss  ')
    await backUp()
    expect(commands.backupsSnapshotCreate).toHaveBeenCalledWith('g1', 'before the boss')
    expect(noteBox().value).toBe('')
  })

  it('limits the note to 200 characters, and says so', async () => {
    app = await openGame()
    expect(noteBox().maxLength).toBe(200)
    expect(sectionText()).toContain('Up to 200 characters')
  })

  it('says that a backup while the game runs can mix moments', async () => {
    app = await openGame()
    expect(sectionText()).toContain(
      'You can back up while the game runs, but a file that the game writes meanwhile can come from another moment than the files beside it.',
    )
  })

  it('says how many files it backed up, and loads the list again', async () => {
    commands.backupsSnapshotCreate.mockResolvedValue(made({ file_count: 12 }))
    app = await openGame()
    commands.backupsSnapshotsList.mockClear()
    commands.backupsSnapshotsList.mockResolvedValue(ok([snapshot({ note: 'new one' })]))
    await backUp()
    expect(statuses(section())).toEqual(['Backup made: 12 files, 3.0 MB.'])
    expect(commands.backupsSnapshotsList).toHaveBeenCalledWith('g1')
    expect(sectionText()).toContain('new one')
    expect(sectionAlerts()).toEqual([])
  })

  it('says "1 file" for one file', async () => {
    commands.backupsSnapshotCreate.mockResolvedValue(made({ file_count: 1, total_size: 1 }))
    app = await openGame()
    await backUp()
    expect(statuses(section())).toEqual(['Backup made: 1 file, 1 byte.'])
  })

  it('puts the focus back on the button, which was disabled meanwhile', async () => {
    commands.backupsSnapshotCreate.mockResolvedValue(made())
    app = await openGame()
    await backUp()
    expect(document.activeElement).toBe(sectionButton(NOW).element)
  })
})

describe('the skipped files', () => {
  const skipped = [
    { relative_path: 'saves/link.sav', reason: 'link' },
    { relative_path: 'saves/pipe', reason: 'special' },
    { relative_path: 'a:b.sav', reason: 'invalid_path' },
    { relative_path: 'Save.SAV', reason: 'case_clash' },
    { relative_path: 'locked.sav', reason: 'unreadable' },
  ]

  it('are counted, and listed with a reason in words', async () => {
    commands.backupsSnapshotCreate.mockResolvedValue(made({ skipped_count: 5 }, skipped))
    app = await openGame()
    await backUp()
    expect(statuses(section())).toEqual(['Backup made: 12 files, 3.0 MB. 5 files skipped.'])
    const list = section().querySelector('details')
    expect(list?.querySelector('summary')?.textContent).toBe('Skipped files')
    const items = [...(list?.querySelectorAll('li') ?? [])].map((li) =>
      (li.textContent ?? '').replace(/\s+/g, ' ').trim(),
    )
    expect(items).toEqual([
      'saves/link.sav – a link, which is never followed',
      'saves/pipe – not a normal file',
      'a:b.sav – its name cannot be stored on Windows',
      'Save.SAV – another file has the same name in other letter case',
      'locked.sav – it could not be read',
    ])
    expect(list?.textContent).not.toContain('more')
  })

  it('count the files that the core did not list', async () => {
    commands.backupsSnapshotCreate.mockResolvedValue(made({ skipped_count: 250 }, skipped))
    app = await openGame()
    await backUp()
    expect(statuses(section())[0]).toContain('250 files skipped.')
    expect(section().querySelector('details')?.textContent).toContain('and 245 more')
  })

  it('show a name as text, never as HTML', async () => {
    commands.backupsSnapshotCreate.mockResolvedValue(
      made({ skipped_count: 1 }, [{ relative_path: '<img src=x>.sav', reason: 'link' }]),
    )
    app = await openGame()
    await backUp()
    expect(section().querySelector('details code')?.textContent).toBe('<img src=x>.sav')
    expect(section().querySelector('details img')).toBeNull()
  })

  it('are not mentioned when none was skipped', async () => {
    commands.backupsSnapshotCreate.mockResolvedValue(made())
    app = await openGame()
    await backUp()
    expect(section().querySelector('details')).toBeNull()
    expect(sectionText()).not.toContain('skipped')
  })

  it('go away with the next backup', async () => {
    commands.backupsSnapshotCreate.mockResolvedValueOnce(made({ skipped_count: 1 }, [skipped[0]]))
    app = await openGame()
    await backUp()
    expect(section().querySelector('details')).not.toBeNull()
    commands.backupsSnapshotCreate.mockResolvedValueOnce(made())
    await backUp()
    expect(section().querySelector('details')).toBeNull()
  })
})

describe('the progress', () => {
  it('shows while the command runs, and goes with it', async () => {
    const pending = deferred<unknown>()
    commands.backupsSnapshotCreate.mockReturnValue(pending.promise)
    app = await openGame()
    await sectionButton(NOW).trigger('click')
    expect(sectionText()).toContain('Backing up…')
    expect(section().querySelector('progress')).not.toBeNull()
    // No numbers yet: the bar has no value.
    expect(section().querySelector('progress')?.hasAttribute('value')).toBe(false)
    pending.resolve(made())
    await flushPromises()
    expect(section().querySelector('progress')).toBeNull()
  })

  it('follows backup-progress of this game, and ignores other games and other operations', async () => {
    const pending = deferred<unknown>()
    commands.backupsSnapshotCreate.mockReturnValue(pending.promise)
    app = await openGame()
    await sectionButton(NOW).trigger('click')

    emit(
      'backup-progress',
      progressEvent({ done_files: 3, total_files: 10, done_bytes: 1024, total_bytes: 10240 }),
    )
    await flushPromises()
    expect(sectionText()).toContain('3 of 10 files (1.0 KB of 10.0 KB)')
    const bar = section().querySelector('progress')
    expect(bar?.getAttribute('value')).toBe('0.1')
    expect(bar?.getAttribute('max')).toBe('1')

    emit('backup-progress', progressEvent({ game_id: 'other', done_files: 9 }))
    emit('backup-progress', progressEvent({ operation: 'restore', done_files: 8 }))
    emit('backup-progress', progressEvent({ game_id: null, operation: 'gc', done_files: 7 }))
    await flushPromises()
    expect(sectionText()).toContain('3 of 10 files')
    expect(sectionText()).not.toContain('9 of 10')

    emit('backup-progress', progressEvent({ done_files: 10, done_bytes: 10240 }))
    await flushPromises()
    expect(section().querySelector('progress')?.getAttribute('value')).toBe('1')

    emit('backup-progress', progressEvent({ finished: true }))
    pending.resolve(made())
    await flushPromises()
    expect(section().querySelector('progress')).toBeNull()
  })

  it('shows a snapshot that the core started too, such as an automatic one', async () => {
    app = await openGame()
    emit('backup-progress', progressEvent())
    await flushPromises()
    expect(sectionText()).toContain('Backing up…')
    expect(sectionText()).toContain('3 of 10 files')
    expect(isDisabled(sectionButton(NOW))).toBe(true)
    emit('backup-progress', progressEvent({ finished: true }))
    await flushPromises()
    expect(section().querySelector('progress')).toBeNull()
    expect(isDisabled(sectionButton(NOW))).toBe(false)
  })

  it('counts files when the sizes are not known yet', async () => {
    app = await openGame()
    emit('backup-progress', progressEvent({ total_bytes: 0, done_bytes: 0, done_files: 5 }))
    await flushPromises()
    expect(sectionText()).toContain('5 of 10 files')
    expect(sectionText()).not.toContain('KB')
    expect(section().querySelector('progress')?.getAttribute('value')).toBe('0.5')
  })

  it('has a bar with a name, and one live line that does not change with the numbers', async () => {
    app = await openGame()
    emit('backup-progress', progressEvent())
    await flushPromises()
    expect(section().querySelector('progress')?.getAttribute('aria-label')).toBe('Backing up')
    expect(statuses(section())).toContain('Backing up…')
  })

  it('disables the button while the command runs, and a second click does nothing', async () => {
    const pending = deferred<unknown>()
    commands.backupsSnapshotCreate.mockReturnValue(pending.promise)
    app = await openGame()
    await sectionButton(NOW).trigger('click')
    expect(isDisabled(sectionButton(NOW))).toBe(true)
    await sectionButton(NOW).trigger('click')
    expect(commands.backupsSnapshotCreate).toHaveBeenCalledTimes(1)
    pending.resolve(made())
    await flushPromises()
    expect(isDisabled(sectionButton(NOW))).toBe(false)
  })
})

describe('a failure', () => {
  it.each([
    ['backups.busy', 'already running for this game'],
    ['backups.nothing_to_back_up', 'no file to back up. Check the include and exclude patterns'],
    ['backups.save_path_missing', 'The save folder does not exist'],
    ['backups.root_unavailable', 'The backups folder is not available. Connect its drive'],
    [
      'backups.file_changed',
      'A file kept changing while it was copied. Close the game and try again',
    ],
    ['backups.too_many_files', 'more than 100 000 files'],
    ['backups.unsafe_path', 'A link or an unsafe path was found in the save folder'],
  ])('%s is explained in plain words', async (code, words) => {
    commands.backupsSnapshotCreate.mockResolvedValue(fail(code, 'core words'))
    app = await openGame()
    await backUp()
    expect(sectionAlerts()).toHaveLength(1)
    expect(sectionAlerts()[0]).toContain(words)
    expect(sectionAlerts()[0]).not.toContain('core words')
    expect(statuses(section())).toEqual([])
    expect(isDisabled(sectionButton(NOW))).toBe(false)
  })

  it('backups.save_path_rejected (the folder moved to a refused place) names its reason', async () => {
    commands.backupsSnapshotCreate.mockResolvedValue(
      fail('backups.save_path_rejected', 'x', { reason: 'gtt_data' }),
    )
    app = await openGame()
    await backUp()
    expect(sectionAlerts()[0]).toContain("GTT's own data folder")
  })

  it('backups.no_config says to choose a folder, and the section loads again', async () => {
    commands.backupsSnapshotCreate.mockResolvedValue(fail('backups.no_config', 'x'))
    app = await openGame()
    commands.backupsConfigGet.mockResolvedValue(ok(null))
    await backUp()
    expect(commands.backupsConfigGet).toHaveBeenCalledTimes(2)
    expect(sectionButton('Choose folder…')).toBeDefined()
  })

  it('validation.invalid shows the message of the core, for a note that is not allowed', async () => {
    commands.backupsSnapshotCreate.mockResolvedValue(
      fail('validation.invalid', 'The note cannot have control characters', { field: 'note' }),
    )
    app = await openGame()
    await backUp()
    expect(sectionAlerts()).toEqual(['The note cannot have control characters.'])
  })

  it('shows another failure with a lead-in', async () => {
    commands.backupsSnapshotCreate.mockResolvedValue(fail('internal.io', 'File system error'))
    app = await openGame()
    await backUp()
    expect(sectionAlerts()).toEqual(['The backup could not be made. File system error'])
  })

  it('keeps the note, and goes with the next try', async () => {
    commands.backupsSnapshotCreate.mockResolvedValueOnce(fail('backups.file_changed', 'x'))
    app = await openGame()
    await field('Note (optional)', section()).setValue('keep me')
    await backUp()
    expect(noteBox().value).toBe('keep me')
    commands.backupsSnapshotCreate.mockResolvedValueOnce(made())
    await backUp()
    expect(sectionAlerts()).toEqual([])
    expect(noteBox().value).toBe('')
  })

  it('is not shown with a stale progress bar', async () => {
    app = await openGame(backupConfig())
    // The core's last event may be missed. The end of the command clears the bar.
    const pending = deferred<unknown>()
    commands.backupsSnapshotCreate.mockReturnValue(pending.promise)
    await sectionButton(NOW).trigger('click')
    emit('backup-progress', progressEvent())
    pending.resolve(fail('backups.file_changed', 'x'))
    await flushPromises()
    expect(section().querySelector('progress')).toBeNull()
    expect(isDisabled(sectionButton(NOW))).toBe(false)
  })
})
