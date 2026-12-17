// How far a save backup operation is, from the `backup-progress` event (ADR 0028 § IPC and events). The core sends at
// most about 4 a second for each operation, and always a last one with `finished: true`. A page that watches one game
// sees only its own `snapshot` and `restore`; `gc` and `move` have no game, so the settings page watches `null`.
import { onScopeDispose, reactive } from 'vue'
import { events } from '../bindings'
import type { BackupOperation } from '../models'
import { listenAll } from '../stores/events'

export interface Progress {
  doneFiles: number
  totalFiles: number
  doneBytes: number
  totalBytes: number
}

/** The operations that run now, each with its latest numbers. An operation that does not run has no entry. */
export type RunningOperations = Partial<Record<BackupOperation, Progress>>

/** Call it from a component's `setup`: it stops listening when the component goes away. */
export function useBackupProgress(gameId: () => string | null) {
  const running = reactive<RunningOperations>({})
  let disposed = false
  let stopListening: (() => void) | undefined

  /** Forgets an operation. A command calls it when it ends, in case the last event was missed. */
  function end(operation: BackupOperation): void {
    delete running[operation]
  }

  void listenAll([
    events.backupProgress.listen(({ payload }) => {
      if ((payload.game_id ?? null) !== gameId()) return
      if (payload.finished) {
        end(payload.operation)
        return
      }
      running[payload.operation] = {
        doneFiles: payload.done_files,
        totalFiles: payload.total_files,
        doneBytes: payload.done_bytes,
        totalBytes: payload.total_bytes,
      }
    }),
    // Events were missed, so a last event may be missing too.
    events.coreResync.listen(() => {
      for (const operation of Object.keys(running) as BackupOperation[]) end(operation)
    }),
  ]).then((unlisten) => {
    if (disposed) unlisten()
    else stopListening = unlisten
  })
  onScopeDispose(() => {
    disposed = true
    stopListening?.()
  })

  return { running, end }
}
