import { describe, expect, it } from 'vitest'
import { IpcError } from '../ipc'
import {
  describeBackupError,
  describeRestoreError,
  describeRootError,
  isStale,
  sentence,
} from './errors'
import { countWord, skipReasonWord, triggerWord } from './words'

const error = (code: string, message = code, details?: unknown) =>
  new IpcError({ code, message, details: details as never })

describe('sentence', () => {
  it('adds a full stop only when there is none', () => {
    expect(sentence('The folder is a link')).toBe('The folder is a link.')
    expect(sentence('Done.')).toBe('Done.')
    expect(sentence('Done?')).toBe('Done?')
  })
})

describe('describeBackupError', () => {
  it.each([
    ['root', 'drive or file-system root'],
    ['home', 'your home folder'],
    ['user_folder', 'Documents or Downloads'],
    ['system_folder', 'system folder'],
    ['shared_folder', 'Many programs share this folder'],
    ['wine_prefix', 'Wine prefix'],
    ['gtt_data', "GTT's own data folder"],
  ])('says in plain words why a folder with the reason %s is refused', (reason, words) => {
    const message = describeBackupError(
      error('backups.save_path_rejected', 'core text', { reason }),
      'x',
    )
    expect(message).toContain(words)
    expect(message).not.toContain('core text')
  })

  it('falls back to the core message for a reason that it does not know', () => {
    expect(
      describeBackupError(error('backups.save_path_rejected', 'No way', { reason: 'new' }), 'x'),
    ).toBe('No way.')
    expect(describeBackupError(error('backups.save_path_rejected', 'No way'), 'x')).toBe('No way.')
  })

  it('shows the core message for validation.invalid, as a sentence', () => {
    expect(
      describeBackupError(
        error('validation.invalid', 'The folder is a link', { field: 'save_path' }),
        'x',
      ),
    ).toBe('The folder is a link.')
  })

  it.each([
    ['backups.busy', 'already running'],
    ['backups.nothing_to_back_up', 'no file to back up'],
    ['backups.save_path_missing', 'does not exist'],
    ['backups.root_unavailable', 'Connect its drive'],
    ['backups.file_changed', 'kept changing'],
    ['backups.too_many_files', '100 000 files'],
    ['backups.no_config', 'no save folder'],
    ['backups.unsafe_path', 'A link or an unsafe path'],
    ['backups.game_running', 'The game is running'],
    ['backups.blob_corrupt', 'damaged'],
    ['backups.write_failed', 'could not be written'],
    ['backups.snapshot_not_found', 'no longer exists'],
    ['game.not_found', 'no longer exists'],
  ])('has its own text for %s', (code, words) => {
    expect(describeBackupError(error(code, 'core text'), 'x')).toContain(words)
  })

  it('gives an unknown code the lead-in and the core message', () => {
    expect(
      describeBackupError(error('internal.io', 'File system error'), 'The backup failed.'),
    ).toBe('The backup failed. File system error')
  })
})

describe('isStale', () => {
  it('is true for the errors that say the list is out of date', () => {
    expect(isStale(error('backups.snapshot_not_found'))).toBe(true)
    expect(isStale(error('backups.no_config'))).toBe(true)
    expect(isStale(error('game.not_found'))).toBe(true)
    expect(isStale(error('backups.busy'))).toBe(false)
  })
})

describe('describeRestoreError', () => {
  it('says nothing was written when the details have no pre-restore key', () => {
    const failure = describeRestoreError(error('backups.game_running'))
    expect(failure).toMatchObject({ halfWay: false, preRestoreSnapshotId: null })
    expect(failure.message).toContain('The game is running')
  })

  it('knows a failure half way by the key, and takes the snapshot id', () => {
    const failure = describeRestoreError(
      error('backups.blob_corrupt', 'x', { pre_restore_snapshot_id: 'pre1' }),
    )
    expect(failure).toEqual({
      message: 'A backed-up file is damaged.',
      halfWay: true,
      preRestoreSnapshotId: 'pre1',
    })
  })

  it('knows a failure half way with no snapshot (the key is null)', () => {
    const failure = describeRestoreError(
      error('backups.write_failed', 'x', { pre_restore_snapshot_id: null }),
    )
    expect(failure).toMatchObject({ halfWay: true, preRestoreSnapshotId: null })
  })

  it('does not say that nothing was done when an unsafe path stops a restore half way', () => {
    const half = describeRestoreError(
      error('backups.unsafe_path', 'x', { pre_restore_snapshot_id: 'pre1' }),
    )
    expect(half.message).not.toContain('nothing was done')
    expect(describeRestoreError(error('backups.unsafe_path')).message).toContain('nothing was done')
  })

  it('ignores details that are not an object', () => {
    expect(describeRestoreError(error('backups.busy', 'x', 'text')).halfWay).toBe(false)
    expect(
      describeRestoreError(error('backups.busy', 'x', ['pre_restore_snapshot_id'])).halfWay,
    ).toBe(false)
  })
})

describe('describeRootError', () => {
  it.each([
    ['invalid_path', 'path is not supported'],
    ['not_folder', 'does not exist'],
    ['link', 'is a link'],
    ['root', 'drive or file-system root'],
    ['system_folder', 'system folder'],
    ['blobs_not_empty', 'blobs folder'],
    ['current_root', 'current backups folder'],
    ['gtt_data', "GTT's data folder"],
    ['save_path', 'save folder of a game'],
  ])('says why a folder with the reason %s cannot hold the backups', (reason, words) => {
    expect(describeRootError(error('backups.root_rejected', 'core', { reason }))).toContain(words)
  })

  it.each([
    ['blob_corrupt', 'damaged or missing'],
    ['database', 'could not save the new folder'],
    ['write_failed', 'disk may be full'],
    ['stopped', 'closed during the move'],
  ])(
    'says why a move with the reason %s stopped, and that the old folder stays',
    (reason, words) => {
      const message = describeRootError(error('backups.move_failed', 'core', { reason }))
      expect(message).toContain(words)
      expect(message).toContain('current folder stays in use')
    },
  )

  it('has text for a reason that it does not know', () => {
    expect(describeRootError(error('backups.root_rejected', 'core', { reason: 'new' }))).toBe(
      'This folder cannot hold the save backups.',
    )
    expect(describeRootError(error('backups.move_failed', 'core', { reason: 'new' }))).toContain(
      'stay in the current folder',
    )
  })

  it('has text for a missing current root and for other codes', () => {
    expect(describeRootError(error('backups.root_unavailable'))).toContain('Connect its drive')
    expect(describeRootError(error('internal.io', 'File system error'))).toBe(
      'The backups folder could not be changed. File system error',
    )
  })
})

describe('the words', () => {
  it('names the triggers, and shows one that it does not know as it is', () => {
    expect(triggerWord('auto')).toBe('Automatic')
    expect(triggerWord('manual')).toBe('Manual')
    expect(triggerWord('pre_restore')).toBe('Before restore')
    expect(triggerWord('cloud_restore')).toBe('cloud_restore')
  })

  it('gives a phrase for every skip reason', () => {
    for (const reason of ['link', 'special', 'invalid_path', 'case_clash', 'unreadable']) {
      expect(skipReasonWord(reason)).not.toBe(reason)
    }
    expect(skipReasonWord('new_reason')).toBe('new_reason')
  })

  it('counts', () => {
    expect(countWord(1, 'file')).toBe('1 file')
    expect(countWord(0, 'file')).toBe('0 files')
    expect(countWord(2, 'link')).toBe('2 links')
  })
})
