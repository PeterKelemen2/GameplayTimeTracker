// The games list: loaded through `games_list`, refreshed on the events that change it.
import { reactive } from 'vue'
import { commands, events } from '../bindings'
import { toIpcError, unwrap, type IpcError } from '../ipc'
import type { GameSummary } from '../models'
import { listenAll } from './events'

export function createGames() {
  const state = reactive({
    games: [] as GameSummary[],
    /** True after the first successful load, so the UI can tell "still loading" from "no games". */
    loaded: false,
    error: null as IpcError | null,
  })
  let reloads = 0
  let started: Promise<void> | undefined
  let stopListening: (() => void) | undefined

  /** Reads the list again. Only the newest read counts, so a slow old answer cannot replace a fresh one. */
  async function reload(): Promise<void> {
    const mine = ++reloads
    try {
      const games = await unwrap(commands.gamesList())
      if (mine !== reloads) return
      state.games = games
      state.loaded = true
      state.error = null
    } catch (thrown) {
      if (mine === reloads) state.error = toIpcError(thrown)
    }
  }

  /**
   * A session ended: its time now belongs to the total. The core has the true numbers after the reload, but the
   * running clock stops at once, so without this the total would drop for a moment.
   */
  function addEndedSession(gameId: string, startedAt: number, endedAt: number): void {
    const game = state.games.find((g) => g.id === gameId)
    if (game) {
      game.total_seconds += Math.max(0, Math.round((endedAt - startedAt) / 1000))
      game.last_played_at = endedAt
    }
  }

  function start(): Promise<void> {
    started ??= (async () => {
      stopListening = await listenAll([
        events.gamesChanged.listen(() => void reload()),
        events.sessionEnded.listen(({ payload }) => {
          addEndedSession(payload.game_id, payload.started_at, payload.ended_at)
          void reload()
        }),
        events.coreResync.listen(() => void reload()),
        // A new icon has a new file name: the list must read it again.
        events.assetsChanged.listen(() => void reload()),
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

  return {
    state,
    start,
    stop,
    reload,
    byId: (id: string): GameSummary | undefined => state.games.find((g) => g.id === id),
  }
}

export type GamesStore = ReturnType<typeof createGames>
