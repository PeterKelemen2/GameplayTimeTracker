// The cloud account for the UI: `cloud_status`, read again on every `cloud-sync-changed`. Call it from a
// component's `setup`: it stops listening when the component goes away.
import { onScopeDispose, reactive } from 'vue'
import { commands, events, type CloudStatus_Serialize as CloudStatus } from '../bindings'
import { toIpcError, unwrap, type IpcError } from '../ipc'
import { listenAll } from '../stores/events'

export function useCloudStatus() {
  const state = reactive({
    /** `null` when there is no account (or before the first answer). */
    status: null as CloudStatus | null,
    loaded: false,
    error: null as IpcError | null,
  })
  let reloads = 0
  let disposed = false
  let stopListening: (() => void) | undefined

  async function reload(): Promise<void> {
    const mine = ++reloads
    try {
      const status = await unwrap(commands.cloudStatus())
      if (mine !== reloads || disposed) return
      state.status = status
      state.error = null
      state.loaded = true
    } catch (thrown) {
      if (mine === reloads && !disposed) state.error = toIpcError(thrown)
    }
  }

  void (async () => {
    const unlisten = await listenAll([
      events.cloudSyncChanged.listen(() => void reload()),
      events.coreResync.listen(() => void reload()),
    ])
    if (disposed) unlisten()
    else stopListening = unlisten
    await reload()
  })()
  onScopeDispose(() => {
    disposed = true
    stopListening?.()
  })

  return { state, reload }
}
