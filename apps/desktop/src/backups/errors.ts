// What to tell the user when a save backup command failed (ADR 0028, ADR 0030). The code decides the text. The
// core's messages never hold a path, but the page keeps its own words for each code and each reason, so the advice
// says what to do next. A `validation.invalid` error shows the core's message, which names the rule that was broken.
import { describeError } from '../game/errors'
import type { IpcError } from '../ipc'

/** The core's message as a sentence: a full stop is added when there is none. */
export const sentence = (text: string): string => (/[.!?]$/.test(text) ? text : `${text}.`)

/** Why a folder cannot be a save folder (`reason` of `backups.save_path_rejected`, ADR 0028 § The save path check). */
const SAVE_PATH_REASONS: Record<string, string> = {
  root: 'This folder is a drive or file-system root. Choose the folder that holds the saves of the game.',
  home: 'This folder is your home folder, or it holds your home folder. Choose a folder inside it.',
  user_folder:
    'This is a folder like Documents or Downloads, which holds many other things. Choose a folder inside it.',
  system_folder: 'This is a system folder. Choose the folder that holds the saves of the game.',
  shared_folder:
    'Many programs share this folder. Choose a folder inside it that belongs to the game.',
  wine_prefix:
    'This is the top of a Wine prefix, or a user folder in it. Choose the save folder of the game inside it.',
  gtt_data:
    "This is GTT's own data folder or backups folder, or it holds one of them. Choose the save folder of the game.",
}

/** The codes whose text does not depend on a reason. */
const PLAIN: Record<string, string> = {
  'backups.busy': 'This is already running for this game. Wait until it ends.',
  'backups.nothing_to_back_up':
    'The save folder has no file to back up. Check the include and exclude patterns.',
  'backups.save_path_missing':
    'The save folder does not exist. Check that it is there, or choose another folder.',
  'backups.root_unavailable':
    'The backups folder is not available. Connect its drive, then try again. In Settings you can choose another folder.',
  'backups.file_changed': 'A file kept changing while it was copied. Close the game and try again.',
  'backups.too_many_files':
    'The save folder has more than 100 000 files. Choose a smaller folder, or leave files out with the exclude patterns.',
  'backups.no_config': 'This game has no save folder. Choose one first.',
  'backups.unsafe_path':
    'A link or an unsafe path was found in the save folder, so nothing was done.',
  'backups.game_running': 'The game is running. Close it, then try again.',
  'backups.blob_corrupt': 'A backed-up file is damaged.',
  'backups.write_failed': 'A file could not be written.',
  'backups.snapshot_not_found': 'This snapshot no longer exists. It may have been deleted.',
}

/** `failure` is the lead-in for an error that has no text here, followed by the core's message. */
export function describeBackupError(error: IpcError, failure: string): string {
  if (error.code === 'backups.save_path_rejected') {
    return SAVE_PATH_REASONS[error.detail('reason') ?? ''] ?? sentence(error.message)
  }
  if (error.code === 'validation.invalid') return sentence(error.message)
  return PLAIN[error.code] ?? describeError(error, failure)
}

/** Whether `error` is a code that tells the page its list is out of date. */
export const isStale = (error: IpcError): boolean =>
  error.code === 'backups.snapshot_not_found' ||
  error.code === 'backups.no_config' ||
  error.code === 'game.not_found'

/** How a restore failed. */
export interface RestoreFailure {
  message: string
  /** The restore had started to write: some files may be new. The core says so with `pre_restore_snapshot_id`. */
  halfWay: boolean
  /** The snapshot of the files as they were before the restore, or `null` when there was none. */
  preRestoreSnapshotId: string | null
}

/**
 * A failed restore. The core names the `pre_restore` snapshot in the details of a failure after the restore began
 * to write (`pre_restore_snapshot_id`, a string or `null`). Without that key nothing was written.
 */
export function describeRestoreError(error: IpcError): RestoreFailure {
  const details = error.details
  const halfWay =
    typeof details === 'object' &&
    details !== null &&
    !Array.isArray(details) &&
    'pre_restore_snapshot_id' in details
  const base =
    halfWay && error.code === 'backups.unsafe_path'
      ? 'A link or an unsafe path was found in the save folder.'
      : describeBackupError(error, 'The snapshot could not be restored.')
  return { message: base, halfWay, preRestoreSnapshotId: error.detail('pre_restore_snapshot_id') }
}

/** Why a folder cannot be the backups root (`reason` of `backups.root_rejected`, ADR 0030). */
const ROOT_REASONS: Record<string, string> = {
  invalid_path: 'This folder cannot be used: its path is not supported.',
  not_folder: 'This folder does not exist.',
  link: 'This folder is a link. Choose the folder that it points to.',
  root: 'A drive or file-system root cannot hold the save backups.',
  system_folder: 'A system folder cannot hold the save backups.',
  blobs_not_empty:
    'This folder already has a blobs folder with files in it. Choose another folder.',
  current_root:
    'This is the current backups folder, or a folder inside it or around it. Choose another folder.',
  gtt_data: "A folder inside GTT's data folder cannot hold the save backups.",
  save_path:
    'The save folder of a game, or a folder inside or around one, cannot hold the save backups.',
}

/** Why a move stopped (`reason` of `backups.move_failed`). The old folder stays in use in every case. */
const MOVE_REASONS: Record<string, string> = {
  blob_corrupt:
    'A backed-up file in the current backups folder is damaged or missing, so nothing was moved. The current folder stays in use.',
  database:
    'GTT could not save the new folder, so nothing was moved. The current folder stays in use.',
  write_failed:
    'A file could not be written to the new folder. The disk may be full. The current folder stays in use.',
  stopped: 'GTT closed during the move. The current folder stays in use.',
}

/** What to tell the user when moving the backups root failed. */
export function describeRootError(error: IpcError): string {
  const reason = error.detail('reason') ?? ''
  if (error.code === 'backups.root_rejected') {
    return ROOT_REASONS[reason] ?? 'This folder cannot hold the save backups.'
  }
  if (error.code === 'backups.move_failed') {
    return (
      MOVE_REASONS[reason] ??
      'The save backups could not be moved. They stay in the current folder.'
    )
  }
  if (error.code === 'backups.root_unavailable') {
    return 'The current backups folder is not available. Connect its drive, then try again.'
  }
  return describeBackupError(error, 'The backups folder could not be changed.')
}
