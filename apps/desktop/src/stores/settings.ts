// The settings, as `settings_get_all` returns them. The UI reads them and reloads on `settings-changed`.
import { computed, reactive } from 'vue'
import { commands, events } from '../bindings'
import { toIpcError, unwrap, type IpcError } from '../ipc'
import type { Value } from '../models'
import { listenAll } from './events'

export function createSettings() {
  const state = reactive({
    values: {} as Record<string, Value>,
    loaded: false,
    error: null as IpcError | null,
  })
  let reloads = 0
  let started: Promise<void> | undefined
  let stopListening: (() => void) | undefined

  async function reload(): Promise<void> {
    const mine = ++reloads
    try {
      const values = await unwrap(commands.settingsGetAll())
      if (mine !== reloads) return
      state.values = values
      state.loaded = true
      state.error = null
    } catch (thrown) {
      if (mine === reloads) state.error = toIpcError(thrown)
    }
  }

  function start(): Promise<void> {
    started ??= (async () => {
      stopListening = await listenAll([
        events.settingsChanged.listen(() => void reload()),
        events.coreResync.listen(() => void reload()),
      ])
      await reload()
    })()
    return started
  }

  function stop(): void {
    stopListening?.()
    stopListening = undefined
    started = undefined
  }

  /** Stores a setting through the core, which validates it, then reloads. Throws an `IpcError` when refused. */
  async function set(key: string, value: Value): Promise<void> {
    await unwrap(commands.settingsSet(key, value))
    await reload()
  }

  return {
    state,
    set,
    start,
    stop,
    reload,
    /** `ui.reduced_motion`. False until the settings load. */
    reducedMotion: computed(() => state.values['ui.reduced_motion'] === true),
  }
}

export type SettingsStore = ReturnType<typeof createSettings>
