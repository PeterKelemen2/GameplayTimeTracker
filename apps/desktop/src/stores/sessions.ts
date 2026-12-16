// The running sessions. The core sends no ticks: the UI shows `now - started_at` (desktop.md § Live clock).
import { computed, reactive } from 'vue'
import { commands, events } from '../bindings'
import { toIpcError, unwrap, type IpcError } from '../ipc'
import { listenAll } from './events'

export interface ActiveSession {
  sessionId: string
  /** Unix epoch milliseconds. */
  startedAt: number
}

export function createActiveSessions() {
  const state = reactive({
    /** One running session per game, by game ID. */
    byGame: {} as Record<string, ActiveSession>,
    loaded: false,
    error: null as IpcError | null,
  })
  let version = 0
  let loading = 0
  let started: Promise<void> | undefined
  let stopListening: (() => void) | undefined

  async function reload(): Promise<void> {
    const mine = ++version
    loading++
    try {
      const sessions = await unwrap(commands.sessionsActive())
      if (mine !== version) return
      const byGame: Record<string, ActiveSession> = {}
      for (const s of sessions) {
        if (s.ended_at === null) byGame[s.game_id] = { sessionId: s.id, startedAt: s.started_at }
      }
      state.byGame = byGame
      state.loaded = true
      state.error = null
    } catch (thrown) {
      if (mine === version) state.error = toIpcError(thrown)
    } finally {
      loading--
    }
  }

  /** An event changed the state while a load was running: that load may be out of date, so load again. */
  function changed(): void {
    version++
    if (loading > 0) void reload()
  }

  function start(): Promise<void> {
    started ??= (async () => {
      stopListening = await listenAll([
        events.sessionStarted.listen(({ payload }) => {
          state.byGame[payload.game_id] = {
            sessionId: payload.session_id,
            startedAt: payload.started_at,
          }
          changed()
        }),
        events.sessionEnded.listen(({ payload }) => {
          // A late end event of an older session must not stop the clock of a newer one.
          if (state.byGame[payload.game_id]?.sessionId === payload.session_id) {
            delete state.byGame[payload.game_id]
          }
          changed()
        }),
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

  /** True while at least one session runs. The shared clock ticks only then. */
  const anyRunning = computed(() => Object.keys(state.byGame).length > 0)

  return {
    state,
    start,
    stop,
    reload,
    anyRunning,
    startedAt: (gameId: string): number | undefined => state.byGame[gameId]?.startedAt,
  }
}

export type ActiveSessionsStore = ReturnType<typeof createActiveSessions>
