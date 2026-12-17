// What the two places that import Gameplay Time Tracker 2 data share: the library banner and Settings → Data. The
// core opens every picker and shows every confirmation itself (ADR 0014, ADR 0027), so the page only starts the
// command and shows what comes back.
import type {
  LegacyImportOutcome_Serialize as LegacyImportOutcome,
  LegacySummary_Serialize as LegacySummary,
  ShortcutOutcome,
} from '../bindings'
import { toIpcError, unwrap, type CommandResult } from '../ipc'
import { useGames, useSettings } from '../stores'
import { describeLegacyError, type Failure } from './errors'

/** What an import command did, in the three ways the page tells apart. */
export type LegacyRun =
  | { kind: 'imported'; summary: LegacySummary; shortcut: ShortcutOutcome }
  /** The user closed the picker or declined the confirmation: they said no, so the page shows nothing. */
  | { kind: 'nothing' }
  | { kind: 'failed'; failure: Failure }

/**
 * Runs one of the import commands (`legacy_import_detected`, which never returns `null`, or
 * `legacy_import_via_picker`) and sorts its answer. It never throws.
 */
export async function runLegacyImport(
  start: () => Promise<CommandResult<LegacyImportOutcome | null>>,
  source: 'folder' | 'detected',
): Promise<LegacyRun> {
  try {
    const outcome = await unwrap(start())
    if (outcome === null || outcome.outcome === 'declined') return { kind: 'nothing' }
    return { kind: 'imported', summary: outcome.summary, shortcut: outcome.startup_shortcut }
  } catch (thrown) {
    return { kind: 'failed', failure: describeLegacyError(toIpcError(thrown), source) }
  }
}

/**
 * After an import wrote data, the stores load again. The core's `games-changed` and `settings-changed` events do the
 * same, but a replace must not leave deleted games on the screen if one event is missed.
 */
export function refreshAfterImport(): void {
  void useGames().reload()
  void useSettings().reload()
}
