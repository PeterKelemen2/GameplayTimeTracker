// The stores of the UI: plain reactive modules, one per domain (frontend.md § State). Each one is created on
// first use. `startStores()` loads them all and listens for the core's events.
import { createActiveSessions, type ActiveSessionsStore } from './sessions'
import { createGames, type GamesStore } from './games'
import { createNow, type NowClock } from './now'
import { createSettings, type SettingsStore } from './settings'

let games: GamesStore | undefined
let sessions: ActiveSessionsStore | undefined
let settings: SettingsStore | undefined
let clock: NowClock | undefined

export const useGames = (): GamesStore => (games ??= createGames())
export const useActiveSessions = (): ActiveSessionsStore => (sessions ??= createActiveSessions())
export const useSettings = (): SettingsStore => (settings ??= createSettings())

/** The shared live clock, in Unix epoch milliseconds. It ticks only while a session runs. */
export function useNow() {
  clock ??= createNow(() => useActiveSessions().anyRunning.value)
  return clock.now
}

/** Loads every store and starts listening to the core's events. Resolves when the first loads are done. */
export async function startStores(): Promise<void> {
  useNow() // Creates the clock, which then follows the running sessions.
  await Promise.all([useGames().start(), useActiveSessions().start(), useSettings().start()])
}

/** Stops listening and forgets all state. For tests, which need fresh stores. */
export function resetStores(): void {
  games?.stop()
  sessions?.stop()
  settings?.stop()
  clock?.dispose()
  games = sessions = settings = clock = undefined
}
