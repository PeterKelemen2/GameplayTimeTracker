// The add-game flow. The core opens the native file picker itself and creates the game, so the webview never
// sends a file path (`games_add_via_picker`): a script in the page cannot make the core read a path it picked.
import { reactive } from 'vue'
import { commands } from '../bindings'
import { toIpcError, unwrap } from '../ipc'
import { useGames } from '../stores'
import { addGameMessage } from './errors'

export function useAddGame() {
  const games = useGames()
  const state = reactive({
    /** True while the picker is open and the game is being created. */
    busy: false,
    /** Text for the user when the last attempt failed. */
    error: null as string | null,
    /** The game that the last attempt added. */
    added: null as { id: string; name: string } | null,
  })

  async function pick(): Promise<void> {
    if (state.busy) return
    state.busy = true
    state.error = null
    state.added = null
    try {
      const game = await unwrap(commands.gamesAddViaPicker())
      if (game === null) return // The user closed the picker.
      state.added = { id: game.id, name: game.name }
      void games.reload() // The `games-changed` event does the same, but this does not depend on it.
    } catch (thrown) {
      state.error = addGameMessage(toIpcError(thrown), (id) => games.byId(id)?.name)
    } finally {
      state.busy = false
    }
  }

  return { state, pick }
}
