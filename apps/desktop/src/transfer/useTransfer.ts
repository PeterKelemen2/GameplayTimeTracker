// Settings → Data: export, import and the import of Gameplay Time Tracker 2 data (desktop.md § Export, import and
// database backup). Each action is one command. The core opens the picker and asks for confirmation in a native
// dialog; the page sends only the mode of a JSON import, never a path, and never confirms for the user.
import { ref, shallowRef } from 'vue'
import {
  commands,
  type ImportMode,
  type ImportSummary_Serialize as ImportSummary,
  type LegacySummary_Serialize as LegacySummary,
  type ShortcutOutcome,
} from '../bindings'
import { toIpcError, unwrap } from '../ipc'
import { describeExportError, describeImportError, type Failure } from './errors'
import { refreshAfterImport, runLegacyImport } from './run'

/** What the section shows below the buttons. One result at a time: a new action clears the last one. */
export type DataResult =
  | { kind: 'exported' }
  | { kind: 'imported'; summary: ImportSummary }
  | { kind: 'legacy'; summary: LegacySummary; shortcut: ShortcutOutcome }
  | { kind: 'failed'; part: 'transfer' | 'legacy'; failure: Failure }

export function useTransfer() {
  /** True while a picker, a dialog or a write is open for any of the three actions. They do not run together. */
  const busy = ref(false)
  const mode = ref<ImportMode>('merge')
  const result = shallowRef<DataResult | null>(null)

  /** Runs `action` once at a time. `busy` is set before the first `await`, so a second click does nothing. */
  async function exclusive(action: () => Promise<DataResult | null>): Promise<void> {
    if (busy.value) return
    busy.value = true
    result.value = null
    try {
      result.value = await action()
    } finally {
      busy.value = false
    }
  }

  const exportAll = (): Promise<void> =>
    exclusive(async () => {
      try {
        // `false`: the user closed the save dialog, which is no error.
        return (await unwrap(commands.transferExportViaPicker())) ? { kind: 'exported' } : null
      } catch (thrown) {
        const message = describeExportError(toIpcError(thrown))
        return {
          kind: 'failed',
          part: 'transfer',
          failure: { message, releaseUrl: null, link: null },
        }
      }
    })

  const importFile = (): Promise<void> => {
    const chosen = mode.value
    return exclusive(async () => {
      try {
        const outcome = await unwrap(commands.transferImportViaPicker(chosen))
        // `null`: the user closed the picker. `declined`: they did not approve the native confirmation.
        if (outcome === null || outcome.outcome === 'declined') return null
        refreshAfterImport()
        return { kind: 'imported', summary: outcome.summary }
      } catch (thrown) {
        const failure = describeImportError(toIpcError(thrown), chosen)
        return { kind: 'failed', part: 'transfer', failure }
      }
    })
  }

  const importLegacy = (): Promise<void> =>
    exclusive(async () => {
      const run = await runLegacyImport(() => commands.legacyImportViaPicker(), 'folder')
      if (run.kind === 'imported') {
        refreshAfterImport()
        return { kind: 'legacy', summary: run.summary, shortcut: run.shortcut }
      }
      return run.kind === 'failed' ? { kind: 'failed', part: 'legacy', failure: run.failure } : null
    })

  return { busy, mode, result, exportAll, importFile, importLegacy }
}
