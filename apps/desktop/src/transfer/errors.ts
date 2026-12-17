// What to tell the user when an export or an import failed (desktop.md § Export, import and database backup,
// legacy-import.md § Supported versions). The code decides the text. The core's message is shown only where it is a
// fixed text that names a place in the file (`transfer.invalid_file`) or the reason (`validation.invalid`), and as
// extra detail for a code that this page has no text for.
import type { ImportMode, LinkId } from '../bindings'
import type { IpcError } from '../ipc'

/** The text for a failed action, and a web page to offer next to it. */
export interface Failure {
  message: string
  /**
   * The page that explains how to convert old data (`legacy.unsupported_version`), as text. The window may not
   * navigate to a web address, so the page shows the address and never links it (ADR 0033).
   */
  releaseUrl: string | null
  /**
   * The page to offer with a button that calls `links_open` (ADR 0033). The page sends only this ID; Rust holds the
   * address. Never made from the error's details.
   */
  link: LinkId | null
}

const plain = (message: string): Failure => ({ message, releaseUrl: null, link: null })

/** A number from the error's details, or `null`. The details are data from the core, so their shape is checked. */
function numberDetail(error: IpcError, key: string): number | null {
  const details = error.details
  if (typeof details !== 'object' || details === null || Array.isArray(details)) return null
  const value = details[key]
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null
}

/** `transfer_export_via_picker` failed. The file was not written, or the write did not finish. */
export function describeExportError(error: IpcError): string {
  return `The export failed, and no file was written. ${error.message}`
}

/** `transfer_import_via_picker` failed. Nothing was written in any of these cases. */
export function describeImportError(error: IpcError, mode: ImportMode): Failure {
  switch (error.code) {
    case 'transfer.invalid_file':
      // The core's message is fixed text: the array, the index and the field, never a value from the file.
      return plain(`This file cannot be imported, and your data is unchanged. ${error.message}`)
    case 'transfer.too_large':
      return plain('This file is too large to be a GTT export, so it was not imported.')
    case 'transfer.unsupported_version': {
      const found = numberDetail(error, 'found')
      const supported = numberDetail(error, 'supported')
      return plain(
        found !== null && supported !== null
          ? `This file was made by a newer version of GTT (export format version ${found}). This version reads up to version ${supported}. Update GTT, then import the file again.`
          : 'This file was made by a newer version of GTT. Update GTT, then import the file again.',
      )
    }
    case 'transfer.session_running':
      return plain(
        mode === 'replace'
          ? 'A game is running. Replacing your data would delete it under the tracker. Close the game, then try again.'
          : 'A game is running. Close it, then try again.',
      )
    case 'transfer.backup_failed':
      return plain(
        'GTT could not make a backup of its database first, so it imported nothing. Your data is unchanged.',
      )
    default:
      return plain(`The file could not be imported. ${error.message}`)
  }
}

/**
 * An import of Gameplay Time Tracker 2 data failed. `source` says where the files came from: a folder that the user
 * picked, or the place where GTT found them.
 */
export function describeLegacyError(error: IpcError, source: 'folder' | 'detected'): Failure {
  switch (error.code) {
    case 'legacy.not_found':
      return plain(
        source === 'folder'
          ? 'That folder has no data.json. Choose the folder that holds the data.json and settings.json of Gameplay Time Tracker 2.'
          : 'GTT cannot find the data.json of Gameplay Time Tracker 2 any more. Use Import from Gameplay Time Tracker 2 in Settings to choose its folder.',
      )
    case 'legacy.file_rejected':
      return plain(
        'data.json is not a regular file (it may be a link or a folder), so GTT did not read it.',
      )
    case 'legacy.too_large':
      return plain('data.json is too large to import, so GTT imported nothing.')
    case 'legacy.damaged':
      return plain('data.json is damaged: it is not valid JSON. GTT imported nothing.')
    case 'legacy.unsupported_version': {
      const releaseUrl = error.detail('release_url')
      return {
        message:
          'This data was not created by Gameplay Time Tracker 2.0.0. Download v2.0.0 from the releases page, open it once so it converts your data, then run the import again.',
        // Only a web address is shown, never any other text that the details might hold: plain ASCII, no spaces.
        releaseUrl:
          releaseUrl !== null && /^https:\/\/[\x21-\x7e]{1,300}$/.test(releaseUrl)
            ? releaseUrl
            : null,
        link: 'release_v2',
      }
    }
    case 'transfer.backup_failed':
      return plain(
        'GTT could not make a backup of its database first, so it imported nothing. Your data is unchanged.',
      )
    case 'validation.invalid':
      return plain(`That folder cannot be used. ${error.message}`)
    default:
      return plain(`The data could not be imported. ${error.message}`)
  }
}
