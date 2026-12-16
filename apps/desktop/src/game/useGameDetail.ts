// One game with its launch configs and matchers, for the game page. It loads through `games_get` and loads
// again on the events that change the game.
import { onScopeDispose, reactive, watch } from 'vue'
import { commands, events } from '../bindings'
import { toIpcError, unwrap, type IpcError } from '../ipc'
import type { GameDetail } from '../models'
import { listenAll } from '../stores/events'

export type DetailStatus = 'loading' | 'ready' | 'missing' | 'error'

/** Call it from a component's `setup`: it stops listening when the component goes away. */
export function useGameDetail(id: () => string) {
  const state = reactive({
    game: null as GameDetail | null,
    status: 'loading' as DetailStatus,
    error: null as IpcError | null,
  })
  let reloads = 0
  let disposed = false
  let stopListening: (() => void) | undefined

  async function reload(): Promise<void> {
    const mine = ++reloads
    try {
      const game = await unwrap(commands.gamesGet(id()))
      if (mine !== reloads || disposed) return
      state.game = game
      state.status = 'ready'
      state.error = null
    } catch (thrown) {
      if (mine !== reloads || disposed) return
      const error = toIpcError(thrown)
      state.error = error
      if (error.code === 'game.not_found') {
        state.game = null
        state.status = 'missing'
      } else if (state.game === null) {
        state.status = 'error' // A failed refresh keeps showing the game that is already there.
      }
    }
  }

  async function start(): Promise<void> {
    const unlisten = await listenAll([
      events.gamesChanged.listen(({ payload }) => {
        if (payload.game_ids.length === 0 || payload.game_ids.includes(id())) void reload()
      }),
      // The total playtime changes when a session ends.
      events.sessionEnded.listen(({ payload }) => {
        if (payload.game_id === id()) void reload()
      }),
      events.coreResync.listen(() => void reload()),
      events.assetsChanged.listen(({ payload }) => {
        if (payload.game_id === id()) void reload()
      }),
    ])
    if (disposed) unlisten()
    else stopListening = unlisten
    await reload()
  }

  // The page is reused when the route changes from one game to another.
  watch(id, () => {
    state.game = null
    state.status = 'loading'
    void reload()
  })
  onScopeDispose(() => {
    disposed = true
    stopListening?.()
  })
  void start()

  return { state, reload }
}
