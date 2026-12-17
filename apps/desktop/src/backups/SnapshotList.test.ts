import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { SnapshotFile } from '../models'
import { resetStores } from '../stores'
import {
  isDisabled,
  openGame,
  progressEvent,
  rowOf,
  rows,
  section,
  sectionAlerts,
  sectionButton,
  sectionText,
  statuses,
} from '../test/backups'
import { commands, emit, fail, ok, resetCore } from '../test/core'
import { deferred } from '../test/deferred'
import { button, text } from '../test/dom'
import { backupConfig, snapshot } from '../test/fixtures'
import { useTimeZone } from '../test/timezone'
import { localDateTimeFormatter } from '../game/localTime'

vi.mock('../bindings', () => import('../test/core'))

useTimeZone('America/New_York')

/** The page's own formatter, made when it is used: the time zone of a test is set before each test. */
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

const inRow = (id: string, name: string | RegExp) => button(name, rowOf(id))
const rowText = (id: string): string => text(rowOf(id))
const file = (path: string, size = 100): SnapshotFile => ({
  relative_path: path,
  sha256: 'a'.repeat(64),
  size,
  mtime: 0,
})

describe('the list', () => {
  it('says that there is no snapshot yet', async () => {
    app = await openGame()
    expect(rows()).toHaveLength(0)
    expect(sectionText()).toContain('No snapshots yet. Back up now to make the first one.')
  })

  it('lists the snapshots in the order that the core gives, newest first', async () => {
    app = await openGame(backupConfig(), [
      snapshot({ id: 'c', created_at: T0 + 2000 * 60_000 }),
      snapshot({ id: 'b', created_at: T0 + 1000 * 60_000 }),
      snapshot({ id: 'a', created_at: T0 }),
    ])
    expect(rows().map((row) => row.dataset.snapshotId)).toEqual(['c', 'b', 'a'])
  })

  it('shows the local time, the trigger in words, the files, the size, and the note', async () => {
    app = await openGame(backupConfig(), [
      snapshot({
        id: 'm',
        trigger: 'manual',
        note: 'before the boss',
        file_count: 12,
        total_size: 3 * 1024 * 1024,
      }),
      snapshot({
        id: 'a',
        trigger: 'auto',
        created_at: T0 - 86_400_000,
        file_count: 1,
        total_size: 2048,
      }),
      snapshot({
        id: 'p',
        trigger: 'pre_restore',
        created_at: T0 - 2 * 86_400_000,
        file_count: 5,
        total_size: 10,
      }),
    ])
    expect(rowText('m')).toContain(format(T0))
    expect(rowText('m')).toContain('Manual')
    expect(rowText('m')).toContain('12 files, 3.0 MB')
    expect(rowText('m')).toContain('Note: before the boss')
    expect(rowText('a')).toContain('Automatic')
    expect(rowText('a')).toContain('1 file, 2.0 KB')
    expect(rowText('a')).not.toContain('Note:')
    expect(rowText('p')).toContain('Before restore')
    expect(rowText('p')).toContain('5 files, 10 bytes')
    // The time element holds a machine-readable instant.
    expect(rowOf('m').querySelector('time')?.getAttribute('datetime')).toBe(
      new Date(T0).toISOString(),
    )
  })

  it('shows how many files were skipped, only when some were', async () => {
    app = await openGame(backupConfig(), [
      snapshot({ id: 'a', skipped_count: 3 }),
      snapshot({ id: 'b', skipped_count: 1 }),
      snapshot({ id: 'c', skipped_count: 0 }),
    ])
    expect(rowText('a')).toContain('3 files skipped')
    expect(rowText('b')).toContain('1 file skipped')
    expect(rowText('c')).not.toContain('skipped')
  })

  it('shows a note as text, never as HTML', async () => {
    app = await openGame(backupConfig(), [snapshot({ note: '<b>bold</b> & <i>it</i>' })])
    expect(rowOf('sn1').querySelector('b')).toBeNull()
    expect(rowText('sn1')).toContain('<b>bold</b> & <i>it</i>')
  })

  it('names each button of a row by its snapshot, and keeps the visible words', async () => {
    app = await openGame(backupConfig(), [snapshot()])
    const when = format(T0)
    expect(inRow('sn1', 'Files of the snapshot from ' + when).text()).toContain('Files')
    expect(inRow('sn1', `Restore… the snapshot from ${when}`).text()).toContain('Restore…')
    expect(inRow('sn1', `Delete… the snapshot from ${when}`).text()).toContain('Delete…')
  })

  it('has no Restore… and says why for a game with no save folder', async () => {
    app = await openGame(null, [snapshot()])
    expect(rowText('sn1')).not.toContain('Restore…')
    expect(sectionText()).toContain('Choose one again to restore these snapshots')
  })
})

describe('Files', () => {
  it('opens the files of a snapshot, and closes them', async () => {
    commands.backupsSnapshotFiles.mockResolvedValue(
      ok([file('a/one.sav', 2048), file('b/two.sav', 1)]),
    )
    app = await openGame(backupConfig(), [snapshot()])
    const toggle = inRow('sn1', /^Files/)
    expect(toggle.attributes('aria-expanded')).toBe('false')
    expect(commands.backupsSnapshotFiles).not.toHaveBeenCalled()

    await toggle.trigger('click')
    await flushPromises()
    expect(commands.backupsSnapshotFiles).toHaveBeenCalledWith('sn1', null)
    expect(toggle.attributes('aria-expanded')).toBe('true')
    const files = [...rowOf('sn1').querySelectorAll('.files__row')].map((row) => [
      row.querySelector('code')?.textContent,
      row.querySelector('.muted')?.textContent,
    ])
    expect(files).toEqual([
      ['a/one.sav', '2.0 KB'],
      ['b/two.sav', '1 byte'],
    ])
    const region = rowOf('sn1').querySelector('[role="region"]')
    expect(region?.getAttribute('aria-label')).toBe(`Files of the snapshot from ${format(T0)}`)
    expect(region?.getAttribute('tabindex')).toBe('0')

    await toggle.trigger('click')
    expect(toggle.attributes('aria-expanded')).toBe('false')
    expect(rowText('sn1')).not.toContain('a/one.sav')
  })

  it('shows a path as text, never as HTML', async () => {
    commands.backupsSnapshotFiles.mockResolvedValue(ok([file('<img src=x>.sav')]))
    app = await openGame(backupConfig(), [snapshot()])
    await inRow('sn1', /^Files/).trigger('click')
    await flushPromises()
    expect(rowOf('sn1').querySelector('img')).toBeNull()
    expect(rowOf('sn1').querySelector('code')?.textContent).toBe('<img src=x>.sav')
  })

  it('pages by the last path, 500 at a time, with Show more', async () => {
    const page1 = Array.from({ length: 500 }, (_, i) => file(`f${String(i).padStart(4, '0')}.sav`))
    const page2 = Array.from({ length: 500 }, (_, i) => file(`g${String(i).padStart(4, '0')}.sav`))
    const page3 = [file('h0000.sav')]
    commands.backupsSnapshotFiles
      .mockResolvedValueOnce(ok(page1))
      .mockResolvedValueOnce(ok(page2))
      .mockResolvedValueOnce(ok(page3))
    app = await openGame(backupConfig(), [snapshot({ file_count: 1001 })])
    await inRow('sn1', /^Files/).trigger('click')
    await flushPromises()
    expect(rowOf('sn1').querySelectorAll('.files__row')).toHaveLength(500)

    await inRow('sn1', 'Show more').trigger('click')
    await flushPromises()
    expect(commands.backupsSnapshotFiles).toHaveBeenLastCalledWith('sn1', 'f0499.sav')
    expect(rowOf('sn1').querySelectorAll('.files__row')).toHaveLength(1000)

    await inRow('sn1', 'Show more').trigger('click')
    await flushPromises()
    expect(commands.backupsSnapshotFiles).toHaveBeenLastCalledWith('sn1', 'g0499.sav')
    expect(rowOf('sn1').querySelectorAll('.files__row')).toHaveLength(1001)
    // A page of less than 500 is the last one.
    expect(() => inRow('sn1', 'Show more')).toThrow('Expected one button')
  })

  it('has no Show more when the first page is short', async () => {
    commands.backupsSnapshotFiles.mockResolvedValue(ok([file('a.sav')]))
    app = await openGame(backupConfig(), [snapshot()])
    await inRow('sn1', /^Files/).trigger('click')
    await flushPromises()
    expect(() => inRow('sn1', 'Show more')).toThrow('Expected one button')
  })

  it('does not ask twice while a page loads', async () => {
    const pending = deferred<unknown>()
    commands.backupsSnapshotFiles.mockReturnValue(pending.promise)
    app = await openGame(backupConfig(), [snapshot()])
    await inRow('sn1', /^Files/).trigger('click')
    expect(rowText('sn1')).toContain('Loading the files…')
    pending.resolve(ok([file('a.sav')]))
    await flushPromises()
    expect(commands.backupsSnapshotFiles).toHaveBeenCalledTimes(1)
  })

  it('shows an error with Try again', async () => {
    commands.backupsSnapshotFiles.mockResolvedValueOnce(fail('internal.database', 'Database error'))
    app = await openGame(backupConfig(), [snapshot()])
    await inRow('sn1', /^Files/).trigger('click')
    await flushPromises()
    expect(sectionAlerts()[0]).toContain('The files could not be loaded. Database error')
    commands.backupsSnapshotFiles.mockResolvedValueOnce(ok([file('a.sav')]))
    await inRow('sn1', 'Try again').trigger('click')
    await flushPromises()
    expect(sectionAlerts()).toEqual([])
    expect(rowText('sn1')).toContain('a.sav')
  })

  it('says that the snapshot is gone, and loads the list again', async () => {
    commands.backupsSnapshotFiles.mockResolvedValue(fail('backups.snapshot_not_found', 'x'))
    app = await openGame(backupConfig(), [snapshot()])
    commands.backupsSnapshotsList.mockClear()
    commands.backupsSnapshotsList.mockResolvedValue(ok([]))
    await inRow('sn1', /^Files/).trigger('click')
    await flushPromises()
    expect(commands.backupsSnapshotsList).toHaveBeenCalledTimes(1)
    expect(rows()).toHaveLength(0)
  })

  it('is not disabled while an operation runs: it only reads', async () => {
    app = await openGame(backupConfig(), [snapshot()])
    emit('backup-progress', progressEvent())
    await flushPromises()
    expect(isDisabled(inRow('sn1', /^Files/))).toBe(false)
  })
})

describe('Delete…', () => {
  it('asks the core with the id only, and lists again after deleted', async () => {
    commands.backupsSnapshotDelete.mockResolvedValue(ok('deleted'))
    app = await openGame(backupConfig(), [snapshot({ id: 'a' }), snapshot({ id: 'b' })])
    commands.backupsSnapshotsList.mockResolvedValue(ok([snapshot({ id: 'b' })]))
    await inRow('a', /^Delete…/).trigger('click')
    await flushPromises()
    expect(commands.backupsSnapshotDelete).toHaveBeenCalledTimes(1)
    expect(commands.backupsSnapshotDelete).toHaveBeenCalledWith('a')
    expect(rows().map((row) => row.dataset.snapshotId)).toEqual(['b'])
    expect(statuses(section())).toEqual([`The snapshot from ${format(T0)} was deleted.`])
    // The row is gone, so the focus goes to the heading of the section.
    expect(document.activeElement).toBe(document.getElementById('backups-title'))
  })

  it('shows nothing when the user declines in the native dialog', async () => {
    commands.backupsSnapshotDelete.mockResolvedValue(ok('declined'))
    app = await openGame(backupConfig(), [snapshot()])
    commands.backupsSnapshotsList.mockClear()
    await inRow('sn1', /^Delete…/).trigger('click')
    await flushPromises()
    expect(sectionAlerts()).toEqual([])
    expect(statuses(section())).toEqual([])
    expect(rows()).toHaveLength(1)
    expect(commands.backupsSnapshotsList).not.toHaveBeenCalled()
    // The button that was disabled while the dialog was open has the focus again.
    expect(document.activeElement).toBe(inRow('sn1', /^Delete…/).element)
  })

  it('disables every button that changes things while the native dialog is open', async () => {
    const pending = deferred<unknown>()
    commands.backupsSnapshotDelete.mockReturnValue(pending.promise)
    app = await openGame(backupConfig(), [snapshot({ id: 'a' }), snapshot({ id: 'b' })])
    await inRow('a', /^Delete…/).trigger('click')
    expect(isDisabled(inRow('a', /^Delete…/))).toBe(true)
    expect(isDisabled(inRow('b', /^Delete…/))).toBe(true)
    expect(isDisabled(inRow('b', /^Restore…/))).toBe(true)
    expect(isDisabled(sectionButton('Back up now'))).toBe(true)
    await inRow('b', /^Delete…/).trigger('click')
    expect(commands.backupsSnapshotDelete).toHaveBeenCalledTimes(1)
    pending.resolve(ok('declined'))
    await flushPromises()
    expect(isDisabled(inRow('b', /^Delete…/))).toBe(false)
  })

  it('says that the snapshot is gone, and loads again', async () => {
    commands.backupsSnapshotDelete.mockResolvedValue(fail('backups.snapshot_not_found', 'x'))
    app = await openGame(backupConfig(), [snapshot()])
    commands.backupsSnapshotsList.mockResolvedValue(ok([]))
    await inRow('sn1', /^Delete…/).trigger('click')
    await flushPromises()
    expect(sectionAlerts()).toEqual(['This snapshot no longer exists. It may have been deleted.'])
    expect(rows()).toHaveLength(0)
  })

  it('shows another failure with a lead-in', async () => {
    commands.backupsSnapshotDelete.mockResolvedValue(fail('internal.database', 'Database error'))
    app = await openGame(backupConfig(), [snapshot()])
    await inRow('sn1', /^Delete…/).trigger('click')
    await flushPromises()
    expect(sectionAlerts()).toEqual(['The snapshot could not be deleted. Database error'])
    expect(rows()).toHaveLength(1)
  })

  it('is off while an operation of the game runs', async () => {
    app = await openGame(backupConfig(), [snapshot()])
    emit('backup-progress', progressEvent())
    await flushPromises()
    await inRow('sn1', /^Delete…/).trigger('click')
    expect(commands.backupsSnapshotDelete).not.toHaveBeenCalled()
  })

  it('also works for a game with no save folder', async () => {
    commands.backupsSnapshotDelete.mockResolvedValue(ok('deleted'))
    app = await openGame(null, [snapshot()])
    commands.backupsSnapshotsList.mockResolvedValue(ok([]))
    await inRow('sn1', /^Delete…/).trigger('click')
    await flushPromises()
    expect(commands.backupsSnapshotDelete).toHaveBeenCalledWith('sn1')
    expect(rows()).toHaveLength(0)
  })
})
