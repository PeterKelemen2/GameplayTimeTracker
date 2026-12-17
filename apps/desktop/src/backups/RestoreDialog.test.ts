import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { resetStores } from '../stores'
import {
  isDisabled,
  openGame,
  progressEvent,
  rowOf,
  sectionAlerts,
  statuses,
} from '../test/backups'
import { commands, emit, fail, ok, resetCore } from '../test/core'
import { deferred } from '../test/deferred'
import { button, hasButton, text } from '../test/dom'
import { backupConfig, snapshot } from '../test/fixtures'
import { useTimeZone } from '../test/timezone'
import { localDateTimeFormatter } from '../game/localTime'
import type { RestorePreview, RestoreSummary } from '../models'

vi.mock('../bindings', () => import('../test/core'))

useTimeZone('America/New_York')

const format = (epochMs: number): string => localDateTimeFormatter()(epochMs)
const T0 = Date.UTC(2026, 11, 14, 20, 0)

let app: Awaited<ReturnType<typeof openGame>>
beforeEach(() => {
  resetCore()
})
afterEach(() => {
  app?.wrapper.unmount()
  resetStores()
})

const dialog = (): HTMLElement | null => document.body.querySelector('[role="dialog"]')
const dialogText = (): string => text(dialog()!)
const dialogAlerts = (): string[] =>
  [...dialog()!.querySelectorAll('[role="alert"]')].map((a) =>
    (a.textContent ?? '').replace(/\s+/g, ' ').trim(),
  )
const inDialog = (name: string | RegExp) => button(name, dialog()!)
const radio = (label: string): HTMLInputElement => {
  const input = [...dialog()!.querySelectorAll('label')].find(
    (l) => l.textContent === label,
  )?.control
  if (!(input instanceof HTMLInputElement)) throw new Error(`no radio ${label}`)
  return input
}
const NORMAL = 'Restore the files'
const EXACT = 'Restore exactly'

const summary = (overrides: Partial<RestoreSummary> = {}): RestoreSummary => ({
  files_written: 12,
  files_deleted: 0,
  links_left: [],
  not_deleted: [],
  pre_restore_snapshot_id: null,
  ...overrides,
})
const preview = (overrides: Partial<RestorePreview> = {}): RestorePreview => ({
  write_count: 12,
  write_bytes: 3 * 1024 * 1024,
  delete_count: 0,
  delete_paths: [],
  links_left: [],
  ...overrides,
})

/** Opens the game page with one snapshot, and its restore dialog. */
async function openDialog(snapshots = [snapshot()]): Promise<void> {
  app = await openGame(backupConfig(), snapshots)
  await button(/^Restore…/, rowOf(snapshots[0]!.id)).trigger('click')
  await flushPromises()
}
const chooseExact = async () => {
  radio(EXACT).click()
  await flushPromises()
}
const restore = async () => {
  await inDialog('Restore…').trigger('click')
  await flushPromises()
}

describe('opening', () => {
  it('opens a modal dialog that names the snapshot, and starts no command', async () => {
    await openDialog([snapshot({ id: 'sn1', trigger: 'auto', file_count: 12 })])
    const box = dialog()
    expect(box).not.toBeNull()
    expect(box?.getAttribute('aria-modal')).toBe('true')
    const title = document.getElementById(box?.getAttribute('aria-labelledby') ?? '')
    expect(title?.textContent).toBe('Restore a snapshot')
    const intro = document.getElementById(box?.getAttribute('aria-describedby') ?? '')
    expect(intro?.textContent?.replace(/\s+/g, ' ').trim()).toBe(
      `Snapshot from ${format(T0)} (Automatic, 12 files, 3.0 MB).`,
    )
    expect(commands.backupsRestore).not.toHaveBeenCalled()
    expect(commands.backupsRestorePreview).not.toHaveBeenCalled()
  })

  it('offers a normal and an exact restore, and starts with the normal one, which has the focus', async () => {
    await openDialog()
    expect(radio(NORMAL).checked).toBe(true)
    expect(radio(EXACT).checked).toBe(false)
    expect(document.activeElement).toBe(radio(NORMAL))
    expect(dialogText()).toContain('Files that are not in the snapshot stay.')
    expect(dialogText()).toContain(
      'Only files that your include and exclude patterns cover are deleted.',
    )
    expect(dialogText()).toContain('A link or a folder is never deleted.')
  })

  it('says what will happen: the system dialog first, then a snapshot, and that the game must not run', async () => {
    await openDialog()
    expect(dialogText()).toContain('A system dialog asks you to confirm first.')
    expect(dialogText()).toContain('as a Before restore snapshot, so that you can undo the restore')
    expect(dialogText()).toContain('The game must not be running')
  })

  it('has Restore… and Cancel', async () => {
    await openDialog()
    expect(hasButton('Restore…', dialog()!)).toBe(true)
    expect(hasButton('Cancel', dialog()!)).toBe(true)
  })
})

describe('a normal restore', () => {
  it('calls backups_restore with the id and exact false, and asks for no preview', async () => {
    commands.backupsRestore.mockResolvedValue(ok({ outcome: 'restored', summary: summary() }))
    await openDialog()
    await restore()
    expect(commands.backupsRestore).toHaveBeenCalledTimes(1)
    expect(commands.backupsRestore).toHaveBeenCalledWith('sn1', false)
    expect(commands.backupsRestorePreview).not.toHaveBeenCalled()
  })

  it('stays open and quiet when the user declines in the native dialog', async () => {
    commands.backupsRestore.mockResolvedValue(ok({ outcome: 'declined' }))
    await openDialog()
    await restore()
    expect(dialog()).not.toBeNull()
    expect(dialogAlerts()).toEqual([])
    expect(statuses(dialog()!)).toEqual([])
    expect(radio(NORMAL).matches(':disabled')).toBe(false)
    expect(isDisabled(inDialog('Restore…'))).toBe(false)
    expect(document.activeElement).toBe(radio(NORMAL))
  })

  it('shows what the restore did', async () => {
    commands.backupsRestore.mockResolvedValue(
      ok({ outcome: 'restored', summary: summary({ files_written: 7 }) }),
    )
    await openDialog()
    await restore()
    expect(dialogText()).toContain('Restored: 7 files written.')
    expect(dialogText()).not.toContain('deleted')
    expect(statuses(dialog()!)[0]).toBe('Restored: 7 files written.')
    expect(hasButton('Restore…', dialog()!)).toBe(false)
    expect(document.activeElement).toBe(inDialog('Close').element)
  })

  it('names the snapshot that holds the files as they were, with its time', async () => {
    commands.backupsRestore.mockResolvedValue(
      ok({ outcome: 'restored', summary: summary({ pre_restore_snapshot_id: 'pre1' }) }),
    )
    await openDialog()
    // The list that the page loads after the restore holds the new snapshot.
    commands.backupsSnapshotsList.mockResolvedValue(
      ok([
        snapshot({ id: 'pre1', trigger: 'pre_restore', created_at: T0 + 3_600_000 }),
        snapshot({ id: 'sn1' }),
      ]),
    )
    await restore()
    expect(dialogText()).toContain(
      `The files as they were before are in the snapshot Before restore from ${format(T0 + 3_600_000)}. You can restore that snapshot to undo this restore.`,
    )
    expect(rowOf('pre1')).not.toBeNull()
  })

  it('says that no snapshot was made when the save folder had no files', async () => {
    commands.backupsRestore.mockResolvedValue(
      ok({ outcome: 'restored', summary: summary({ pre_restore_snapshot_id: null }) }),
    )
    await openDialog()
    await restore()
    expect(dialogText()).toContain('The save folder had no files, so no snapshot was made first.')
  })

  it('lists the links that it left alone, and the files that it did not delete', async () => {
    commands.backupsRestore.mockResolvedValue(
      ok({
        outcome: 'restored',
        summary: summary({
          files_deleted: 1,
          links_left: ['saves/link.sav'],
          not_deleted: ['locked.sav', 'other.sav'],
        }),
      }),
    )
    commands.backupsRestorePreview.mockResolvedValue(ok(preview()))
    await openDialog()
    await chooseExact()
    await restore()
    const box = dialog()!
    expect(dialogText()).toContain('Restored: 12 files written, 1 file deleted.')
    expect(dialogText()).toContain('1 link in the save folder was left as it is:')
    expect(dialogText()).toContain('2 files that an exact restore would delete were kept')
    expect(dialogText()).toContain('could not hold them')
    expect([...box.querySelectorAll('code')].map((c) => c.textContent)).toEqual([
      'saves/link.sav',
      'locked.sav',
      'other.sav',
    ])
  })

  it('loads the list again after a restore, and Close puts the focus back on Restore…', async () => {
    commands.backupsRestore.mockResolvedValue(ok({ outcome: 'restored', summary: summary() }))
    await openDialog()
    commands.backupsSnapshotsList.mockClear()
    await restore()
    expect(commands.backupsSnapshotsList).toHaveBeenCalledWith('g1')
    await inDialog('Close').trigger('click')
    await flushPromises()
    expect(dialog()).toBeNull()
    expect(document.activeElement).toBe(button(/^Restore…/, rowOf('sn1')).element)
  })
})

describe('an exact restore', () => {
  it('asks what it would delete, and lists those files with the counts', async () => {
    commands.backupsRestorePreview.mockResolvedValue(
      ok(
        preview({
          write_count: 12,
          write_bytes: 3 * 1024 * 1024,
          delete_count: 5,
          delete_paths: ['old/a.sav', 'old/b.sav', 'tmp.dat'],
          links_left: ['saves/link.sav'],
        }),
      ),
    )
    await openDialog()
    await chooseExact()
    expect(commands.backupsRestorePreview).toHaveBeenCalledTimes(1)
    expect(commands.backupsRestorePreview).toHaveBeenCalledWith('sn1', true)
    expect(dialogText()).toContain('This restore writes 12 files (3.0 MB).')
    expect(dialogText()).toContain('It deletes 5 files that are not in the snapshot:')
    const region = dialog()!.querySelector('[role="region"]')
    expect(region?.getAttribute('aria-label')).toBe('Files that would be deleted')
    expect(region?.getAttribute('tabindex')).toBe('0')
    expect([...region!.querySelectorAll('code')].map((c) => c.textContent)).toEqual([
      'old/a.sav',
      'old/b.sav',
      'tmp.dat',
    ])
    // The core lists up to 1000 and counts the rest.
    expect(dialogText()).toContain('and 2 more')
    expect(dialogText()).toContain('1 link in the save folder is left as it is:')
    expect(dialogText()).toContain('saves/link.sav')
  })

  it('does not say "and N more" when every file is listed', async () => {
    commands.backupsRestorePreview.mockResolvedValue(
      ok(preview({ delete_count: 2, delete_paths: ['a', 'b'] })),
    )
    await openDialog()
    await chooseExact()
    expect(dialogText()).not.toContain('more')
  })

  it('says that nothing would be deleted', async () => {
    commands.backupsRestorePreview.mockResolvedValue(ok(preview()))
    await openDialog()
    await chooseExact()
    expect(dialogText()).toContain('It deletes no file.')
  })

  it('says "1 file that is not" for one file', async () => {
    commands.backupsRestorePreview.mockResolvedValue(
      ok(preview({ delete_count: 1, delete_paths: ['only.dat'] })),
    )
    await openDialog()
    await chooseExact()
    expect(dialogText()).toContain('It deletes 1 file that is not in the snapshot:')
  })

  it('shows the files as text, never as HTML', async () => {
    commands.backupsRestorePreview.mockResolvedValue(
      ok(preview({ delete_count: 1, delete_paths: ['<img src=x>'] })),
    )
    await openDialog()
    await chooseExact()
    expect(dialog()!.querySelector('img')).toBeNull()
    expect(dialog()!.querySelector('[role="region"] code')?.textContent).toBe('<img src=x>')
  })

  it('keeps Restore… off until the list is there, then calls backups_restore with exact true', async () => {
    const pending = deferred<unknown>()
    commands.backupsRestorePreview.mockReturnValue(pending.promise)
    commands.backupsRestore.mockResolvedValue(
      ok({ outcome: 'restored', summary: summary({ files_deleted: 3 }) }),
    )
    await openDialog()
    await chooseExact()
    expect(dialogText()).toContain('Looking for the files that would be deleted…')
    expect(isDisabled(inDialog('Restore…'))).toBe(true)
    pending.resolve(ok(preview({ delete_count: 3, delete_paths: ['a', 'b', 'c'] })))
    await flushPromises()
    expect(isDisabled(inDialog('Restore…'))).toBe(false)
    await restore()
    expect(commands.backupsRestore).toHaveBeenCalledWith('sn1', true)
    expect(dialogText()).toContain('Restored: 12 files written, 3 files deleted.')
  })

  it('shows 0 deleted files for an exact restore that deleted none', async () => {
    commands.backupsRestorePreview.mockResolvedValue(ok(preview()))
    commands.backupsRestore.mockResolvedValue(ok({ outcome: 'restored', summary: summary() }))
    await openDialog()
    await chooseExact()
    await restore()
    expect(dialogText()).toContain('Restored: 12 files written, 0 files deleted.')
  })

  it('shows a failed preview with Try again, and cannot restore without it', async () => {
    commands.backupsRestorePreview.mockResolvedValueOnce(
      fail('internal.database', 'Database error'),
    )
    await openDialog()
    await chooseExact()
    expect(dialogAlerts()[0]).toContain(
      'The files that would be deleted could not be listed. Database error',
    )
    expect(isDisabled(inDialog('Restore…'))).toBe(true)
    commands.backupsRestorePreview.mockResolvedValueOnce(ok(preview()))
    await inDialog('Try again').trigger('click')
    await flushPromises()
    expect(dialogAlerts()).toEqual([])
    expect(isDisabled(inDialog('Restore…'))).toBe(false)
  })

  it('goes back to a normal restore without the list, and asks for the list only once', async () => {
    commands.backupsRestorePreview.mockResolvedValue(
      ok(preview({ delete_count: 1, delete_paths: ['x'] })),
    )
    commands.backupsRestore.mockResolvedValue(ok({ outcome: 'declined' }))
    await openDialog()
    await chooseExact()
    radio(NORMAL).click()
    await flushPromises()
    expect(dialogText()).not.toContain('It deletes')
    expect(isDisabled(inDialog('Restore…'))).toBe(false)
    await restore()
    expect(commands.backupsRestore).toHaveBeenCalledWith('sn1', false)
    await chooseExact()
    expect(commands.backupsRestorePreview).toHaveBeenCalledTimes(1)
    expect(dialogText()).toContain('It deletes 1 file')
  })
})

describe('while the restore runs', () => {
  it('waits for the native dialog, with the form and Cancel off, and Escape does not close', async () => {
    const pending = deferred<unknown>()
    commands.backupsRestore.mockReturnValue(pending.promise)
    await openDialog()
    await inDialog('Restore…').trigger('click')
    expect(dialogText()).toContain('Waiting for you to confirm in the system dialog…')
    expect(isDisabled(inDialog('Restore…'))).toBe(true)
    expect(isDisabled(inDialog('Cancel'))).toBe(true)
    expect(radio(NORMAL).matches(':disabled')).toBe(true)
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))
    await flushPromises()
    expect(dialog()).not.toBeNull()
    // A second click does nothing.
    await inDialog('Restore…').trigger('click')
    expect(commands.backupsRestore).toHaveBeenCalledTimes(1)
    pending.resolve(ok({ outcome: 'declined' }))
    await flushPromises()
    expect(isDisabled(inDialog('Cancel'))).toBe(false)
  })

  it('shows the progress of the restore, and of the snapshot that it makes first', async () => {
    const pending = deferred<unknown>()
    commands.backupsRestore.mockReturnValue(pending.promise)
    await openDialog()
    await inDialog('Restore…').trigger('click')

    emit('backup-progress', progressEvent({ operation: 'snapshot', done_files: 2, total_files: 4 }))
    await flushPromises()
    expect(dialogText()).toContain('Saving the files that are there now…')
    expect(dialogText()).toContain('2 of 4 files')

    emit('backup-progress', progressEvent({ operation: 'restore', done_files: 6, total_files: 12 }))
    await flushPromises()
    expect(dialogText()).toContain('Restoring…')
    expect(dialogText()).toContain('6 of 12 files')
    expect(dialogText()).not.toContain('Saving the files')
    expect(dialog()!.querySelector('progress')?.getAttribute('aria-label')).toBe('Restoring')

    // Another game's progress is not ours.
    emit(
      'backup-progress',
      progressEvent({ game_id: 'other', operation: 'restore', done_files: 11 }),
    )
    await flushPromises()
    expect(dialogText()).toContain('6 of 12 files')

    emit('backup-progress', progressEvent({ operation: 'restore', finished: true }))
    pending.resolve(ok({ outcome: 'restored', summary: summary() }))
    await flushPromises()
    expect(dialog()!.querySelector('progress')).toBeNull()
  })

  it('turns Restore… off while an automatic snapshot of the game runs', async () => {
    await openDialog()
    emit('backup-progress', progressEvent())
    await flushPromises()
    expect(isDisabled(inDialog('Restore…'))).toBe(true)
    emit('backup-progress', progressEvent({ finished: true }))
    await flushPromises()
    expect(isDisabled(inDialog('Restore…'))).toBe(false)
  })
})

describe('a failure', () => {
  it('that the game runs says so, and the form can be used again after the game is closed', async () => {
    commands.backupsRestore.mockResolvedValueOnce(fail('backups.game_running', 'core words'))
    await openDialog()
    await restore()
    expect(dialogAlerts()).toEqual(['The game is running. Close it, then try again.'])
    expect(isDisabled(inDialog('Restore…'))).toBe(false)
    expect(radio(NORMAL).matches(':disabled')).toBe(false)
    commands.backupsRestore.mockResolvedValueOnce(ok({ outcome: 'restored', summary: summary() }))
    await restore()
    expect(dialogAlerts()).toEqual([])
    expect(dialogText()).toContain('Restored:')
  })

  it('that stops before anything is written (no pre-restore key) says that nothing was done', async () => {
    commands.backupsRestore.mockResolvedValue(fail('backups.unsafe_path', 'x'))
    await openDialog()
    await restore()
    expect(dialogAlerts()).toEqual([
      'A link or an unsafe path was found in the save folder, so nothing was done.',
    ])
    expect(dialogText()).not.toContain('half way')
  })

  it.each([
    ['backups.save_path_missing', 'The save folder does not exist'],
    ['backups.root_unavailable', 'Connect its drive'],
    ['backups.busy', 'already running for this game'],
    ['backups.no_config', 'no save folder'],
  ])('%s is explained', async (code, words) => {
    commands.backupsRestore.mockResolvedValue(fail(code, 'core words'))
    await openDialog()
    await restore()
    expect(dialogAlerts()[0]).toContain(words)
  })

  it('that an exact restore is refused for the save folder names its reason', async () => {
    commands.backupsRestorePreview.mockResolvedValue(ok(preview()))
    commands.backupsRestore.mockResolvedValue(
      fail('backups.save_path_rejected', 'x', { reason: 'user_folder' }),
    )
    await openDialog()
    await chooseExact()
    await restore()
    expect(dialogAlerts()[0]).toContain('Documents or Downloads')
  })

  it('that the snapshot is gone loads the list again', async () => {
    commands.backupsRestore.mockResolvedValue(fail('backups.snapshot_not_found', 'x'))
    await openDialog()
    commands.backupsSnapshotsList.mockClear()
    await restore()
    expect(dialogAlerts()[0]).toContain('no longer exists')
    expect(commands.backupsSnapshotsList).toHaveBeenCalledTimes(1)
  })

  it('shows another failure with a lead-in', async () => {
    commands.backupsRestore.mockResolvedValue(fail('internal.io', 'File system error'))
    await openDialog()
    await restore()
    expect(dialogAlerts()).toEqual(['The snapshot could not be restored. File system error'])
  })

  it.each([
    ['backups.blob_corrupt', 'A backed-up file is damaged.'],
    ['backups.write_failed', 'A file could not be written.'],
  ])(
    '%s half way says that the snapshot made before holds the files as they were',
    async (code, words) => {
      commands.backupsRestore.mockResolvedValue(
        fail(code, 'core words', { pre_restore_snapshot_id: 'pre1' }),
      )
      await openDialog()
      commands.backupsSnapshotsList.mockResolvedValue(
        ok([
          snapshot({ id: 'pre1', trigger: 'pre_restore', created_at: T0 + 3_600_000 }),
          snapshot({ id: 'sn1' }),
        ]),
      )
      await restore()
      expect(dialogAlerts()).toEqual([
        `${words} The restore stopped half way, and the files that it had written stay.`,
      ])
      expect(dialogText()).toContain(
        `The snapshot Before restore from ${format(T0 + 3_600_000)} holds the files as they were. Restore it to go back.`,
      )
      // Nothing to try again: only Close.
      expect(hasButton('Restore…', dialog()!)).toBe(false)
      expect(document.activeElement).toBe(inDialog('Close').element)
      // The list shows the snapshot that was made.
      expect(rowOf('pre1')).not.toBeNull()
    },
  )

  it('half way names the snapshot without its time when the list does not hold it yet', async () => {
    commands.backupsRestore.mockResolvedValue(
      fail('backups.write_failed', 'x', { pre_restore_snapshot_id: 'unknown' }),
    )
    await openDialog()
    await restore()
    expect(dialogText()).toContain('The snapshot Before restore holds the files as they were.')
  })

  it('half way with no snapshot says that none was made', async () => {
    commands.backupsRestore.mockResolvedValue(
      fail('backups.write_failed', 'x', { pre_restore_snapshot_id: null }),
    )
    await openDialog()
    await restore()
    expect(dialogAlerts()[0]).toContain('The restore stopped half way')
    expect(dialogText()).toContain(
      'The save folder had no files before the restore, so no snapshot was made first.',
    )
  })

  it('half way by an unsafe path does not say that nothing was done', async () => {
    commands.backupsRestore.mockResolvedValue(
      fail('backups.unsafe_path', 'x', { pre_restore_snapshot_id: 'pre1' }),
    )
    await openDialog()
    await restore()
    expect(dialogAlerts()[0]).not.toContain('nothing was done')
    expect(dialogAlerts()[0]).toContain('A link or an unsafe path was found in the save folder.')
  })
})

describe('closing and the keyboard', () => {
  it('Cancel closes, and the focus goes back to Restore… of the snapshot', async () => {
    await openDialog()
    await inDialog('Cancel').trigger('click')
    await flushPromises()
    expect(dialog()).toBeNull()
    expect(document.activeElement).toBe(button(/^Restore…/, rowOf('sn1')).element)
    expect(commands.backupsRestore).not.toHaveBeenCalled()
  })

  it('Escape closes', async () => {
    await openDialog()
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))
    await flushPromises()
    expect(dialog()).toBeNull()
    expect(document.activeElement).toBe(button(/^Restore…/, rowOf('sn1')).element)
  })

  it('keeps Tab inside the dialog', async () => {
    await openDialog()
    const last = inDialog('Cancel').element as HTMLElement
    last.focus()
    const forward = new KeyboardEvent('keydown', { key: 'Tab', cancelable: true })
    document.dispatchEvent(forward)
    expect(forward.defaultPrevented).toBe(true)
    expect(dialog()!.contains(document.activeElement)).toBe(true)
    expect(document.activeElement).not.toBe(last)

    const first = dialog()!.querySelector<HTMLElement>('input:not(:disabled)')!
    first.focus()
    const backward = new KeyboardEvent('keydown', { key: 'Tab', shiftKey: true, cancelable: true })
    document.dispatchEvent(backward)
    expect(backward.defaultPrevented).toBe(true)
    expect(document.activeElement).toBe(last)
  })

  it('has no dialog when the page closes, and stops listening for keys', async () => {
    await openDialog()
    app.wrapper.unmount()
    expect(dialog()).toBeNull()
    const event = new KeyboardEvent('keydown', { key: 'Tab', cancelable: true })
    document.dispatchEvent(event)
    expect(event.defaultPrevented).toBe(false)
  })

  it('page alerts stay out of the dialog', async () => {
    commands.backupsRestore.mockResolvedValue(fail('backups.game_running', 'x'))
    await openDialog()
    await restore()
    expect(sectionAlerts().length).toBe(1)
    expect(dialog()!.querySelectorAll('[role="alert"]')).toHaveLength(1)
  })
})
