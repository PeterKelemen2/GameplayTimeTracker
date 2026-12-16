// Starting a game (`launcher_launch`, desktop.md § Launcher). The page sends only ids: the core reads the launch
// config, checks it again, and asks any confirmation in a native dialog that the page cannot see, answer or skip
// (ADR 0018). A declined confirmation is no failure, so it shows nothing.
//
// Used by the game page; the library cards can use it too.
import { reactive } from 'vue'
import { commands } from '../bindings'
import { toIpcError, unwrap, type IpcError } from '../ipc'

/** What a call to `play` ended with. */
export type PlayResult = 'launched' | 'declined' | 'failed' | 'busy'

/**
 * What to tell the user when a launch failed. The code decides the text. For the `launcher.*` codes the core's
 * message follows a fixed start: it says what is wrong and never holds a path.
 */
export function playMessage(error: IpcError): string {
  switch (error.code) {
    case 'launcher.target_missing':
      return "The game's program was not found. It may have been moved or deleted, or its drive is not connected."
    case 'launcher.no_launch_config':
      return 'This game has no launch config yet. Add one under Launch configs to play it.'
    case 'game.not_found':
      return 'This game no longer exists. It may have been deleted.'
    case 'launch_config.not_found':
      return 'This launch config no longer exists. It may have been deleted.'
    default:
      return `The game could not be started. ${error.message}`
  }
}

export function usePlay(gameId: () => string) {
  const state = reactive({
    /** True from the click until the core answers, which includes the time the confirmation is open. */
    busy: false,
    /** The last failure, for flows that branch on its code (`launcher.target_missing` → Locate…). */
    failure: null as IpcError | null,
    /** Text for the user about the last failure. */
    message: null as string | null,
  })

  /** Starts the launch config `launchConfigId`, or the game's default for `null`. */
  async function play(launchConfigId: string | null = null): Promise<PlayResult> {
    if (state.busy) return 'busy'
    state.busy = true
    state.failure = null
    state.message = null
    try {
      return await unwrap(commands.launcherLaunch(gameId(), launchConfigId))
    } catch (thrown) {
      const error = toIpcError(thrown)
      state.failure = error
      state.message = playMessage(error)
      return 'failed'
    } finally {
      state.busy = false
    }
  }

  /** Hides the last failure. */
  function dismiss(): void {
    state.failure = null
    state.message = null
  }

  return { state, play, dismiss }
}
