// The save backups of one game for the game page: its config (or `null`) and its snapshots, newest first. It loads
// through `backups_config_get` and `backups_snapshots_list`, and loads again on `backups-changed` for this game and
// on `core-resync` (ADR 0028 § IPC and events). It also tells whether an operation for this game runs, so the page
// can disable the buttons that start another one.
import { computed, onScopeDispose, reactive, watch } from 'vue'
import { commands, events } from '../bindings'
import { toIpcError, unwrap, type IpcError } from '../ipc'
import type { BackupConfig, Snapshot } from '../models'
import { listenAll } from '../stores/events'
import { useBackupProgress } from './useBackupProgress'

export type BackupsStatus = 'loading' | 'ready' | 'error'

/** Call it from a component's `setup`: it stops listening when the component goes away. */
export function useBackups(gameId: () => string) {
  const state = reactive({
    status: 'loading' as BackupsStatus,
    error: null as IpcError | null,
    config: null as BackupConfig | null,
    snapshots: [] as Snapshot[],
    /** How many commands of this page are in flight (a pick, a backup, a restore, a delete…). */
    active: 0,
  })
  const progress = useBackupProgress(gameId)
  let version = 0
  let disposed = false
  let stopListening: (() => void) | undefined

  /** Whether a snapshot or a restore of this game runs, started here or by the core (an auto snapshot). */
  const busy = computed(
    () =>
      state.active > 0 ||
      progress.running.snapshot !== undefined ||
      progress.running.restore !== undefined,
  )

  /** Runs a command of this page and counts it, so `busy` is `true` from before the first `await` to its end. */
  async function track<T>(work: () => Promise<T>): Promise<T> {
    state.active += 1
    try {
      return await work()
    } finally {
      state.active -= 1
    }
  }

  async function reload(): Promise<void> {
    const mine = ++version
    const id = gameId()
    try {
      const [config, snapshots] = await Promise.all([
        unwrap(commands.backupsConfigGet(id)),
        unwrap(commands.backupsSnapshotsList(id)),
      ])
      if (mine !== version || disposed) return
      state.config = config
      state.snapshots = snapshots
      state.status = 'ready'
      state.error = null
    } catch (thrown) {
      if (mine !== version || disposed) return
      state.error = toIpcError(thrown)
      // A failed refresh keeps showing what is already there.
      if (state.status === 'loading') state.status = 'error'
    }
  }

  /** A command gave the new config: show it at once. The event loads the rest. */
  function setConfig(config: BackupConfig | null): void {
    state.config = config
  }

  async function start(): Promise<void> {
    const unlisten = await listenAll([
      events.backupsChanged.listen(({ payload }) => {
        if (payload.game_id === gameId()) void reload()
      }),
      events.coreResync.listen(() => void reload()),
    ])
    if (disposed) unlisten()
    else stopListening = unlisten
    await reload()
  }

  // The page is reused when the route changes from one game to another.
  watch(gameId, () => {
    state.config = null
    state.snapshots = []
    state.status = 'loading'
    void reload()
  })
  onScopeDispose(() => {
    disposed = true
    stopListening?.()
  })
  void start()

  // `reactive` unwraps `busy`, so a template reads `backups.busy`.
  return reactive({ state, progress, busy, track, reload, setConfig })
}

export type BackupsModel = ReturnType<typeof useBackups>
