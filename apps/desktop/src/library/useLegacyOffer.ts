// The library's offer to import Gameplay Time Tracker 2 data (ADR 0027, legacy-import.md § Detection). The core
// decides whether to offer (`legacy_detect`: the files are at v2's default place on Windows, no import ran, and the
// offer was not dismissed). The page asks once when the library opens, shows what the core found, and calls
// `legacy_import_detected` or `legacy_offer_dismiss`. The core asks for confirmation in a native dialog.
import { ref, shallowRef } from 'vue'
import {
  commands,
  type LegacyDetection_Serialize as LegacyDetection,
  type LegacySummary_Serialize as LegacySummary,
  type ShortcutOutcome,
} from '../bindings'
import { toIpcError, unwrap } from '../ipc'
import type { Failure } from '../transfer/errors'
import { refreshAfterImport, runLegacyImport } from '../transfer/run'

export function useLegacyOffer() {
  /** What the core found, while the banner is on offer. `null`: no banner. */
  const detection = shallowRef<LegacyDetection | null>(null)
  /** True while an import or a dismissal runs: its buttons are disabled, and a second click does nothing. */
  const busy = ref(false)
  const error = shallowRef<Failure | null>(null)
  /** The summary of an import that ran from the banner. It replaces the banner. */
  const done = shallowRef<{ summary: LegacySummary; shortcut: ShortcutOutcome } | null>(null)
  let checks = 0

  /**
   * Asks the core. A failure shows no banner: the offer is optional, and Settings → Data still imports by hand.
   */
  async function check(): Promise<void> {
    const mine = ++checks
    try {
      const found = await unwrap(commands.legacyDetect())
      if (mine !== checks) return
      detection.value = found !== null && found.show_offer ? found : null
    } catch (thrown) {
      if (mine !== checks) return
      detection.value = null
      console.error('Cannot check for Gameplay Time Tracker 2 data', toIpcError(thrown))
    }
  }

  /** The page is going away: an answer that is still on its way is dropped. */
  function stop(): void {
    checks += 1
  }

  async function importNow(): Promise<void> {
    if (busy.value) return
    busy.value = true
    error.value = null
    try {
      const run = await runLegacyImport(() => commands.legacyImportDetected(), 'detected')
      if (run.kind === 'imported') {
        refreshAfterImport()
        done.value = { summary: run.summary, shortcut: run.shortcut }
        detection.value = null
      } else if (run.kind === 'failed') {
        error.value = run.failure
      }
      // `nothing`: the user declined the native confirmation. The banner stays, as it was.
    } finally {
      busy.value = false
    }
  }

  /** Returns true when the offer is gone for good. */
  async function dismiss(): Promise<boolean> {
    if (busy.value) return false
    busy.value = true
    error.value = null
    try {
      await unwrap(commands.legacyOfferDismiss())
      detection.value = null
      return true
    } catch (thrown) {
      error.value = {
        message: `The offer could not be dismissed. ${toIpcError(thrown).message}`,
        releaseUrl: null,
        link: null,
      }
      return false
    } finally {
      busy.value = false
    }
  }

  /** Hides the summary of the import. */
  function closeSummary(): void {
    done.value = null
  }

  return { detection, busy, error, done, check, stop, importNow, dismiss, closeSummary }
}
