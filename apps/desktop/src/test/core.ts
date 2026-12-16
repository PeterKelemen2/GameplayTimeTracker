// A fake of the generated `bindings` module, for tests: `vi.mock('../bindings', () => import('../test/core'))`.
// Commands are mocks that tests script. Events have real listeners, and `emit` plays an event to them.
import { vi, type Mock } from 'vitest'

type Handler = (event: { payload: unknown }) => void
type EventName =
  | 'core-resync'
  | 'games-changed'
  | 'session-ended'
  | 'session-started'
  | 'settings-changed'

const handlers = new Map<EventName, Set<Handler>>()

function makeEvent(name: EventName) {
  return {
    listen: vi.fn<(handler: Handler) => Promise<() => void>>(async (handler) => {
      const set = handlers.get(name) ?? new Set<Handler>()
      handlers.set(name, set.add(handler))
      return () => void set.delete(handler)
    }),
  }
}

export const events = {
  coreResync: makeEvent('core-resync'),
  gamesChanged: makeEvent('games-changed'),
  sessionEnded: makeEvent('session-ended'),
  sessionStarted: makeEvent('session-started'),
  settingsChanged: makeEvent('settings-changed'),
}

/** Plays an event to every listener, as the Tauri shell does. */
export function emit(name: EventName, payload: unknown = null): void {
  for (const handler of handlers.get(name) ?? []) handler({ payload })
}

export const listenerCount = (name: EventName): number => handlers.get(name)?.size ?? 0

const COMMAND_NAMES = [
  'gamesList',
  'gamesGet',
  'gamesAddViaPicker',
  'gamesUpdate',
  'gamesDelete',
  'launchConfigsList',
  'launchConfigsCreate',
  'launchConfigsUpdate',
  'launchConfigsDelete',
  'launchConfigsSetDefault',
  'processesList',
  'processesCreate',
  'processesUpdate',
  'processesDelete',
  'sessionsActive',
  'settingsGetAll',
  'settingsSet',
  'secretsSgdbKeyStatus',
  'secretsSgdbKeySet',
  'secretsSgdbKeyClear',
  'launcherLaunch',
] as const

export const commands = Object.fromEntries(
  COMMAND_NAMES.map((name) => [name, vi.fn<(...args: unknown[]) => Promise<unknown>>()]),
) as Record<(typeof COMMAND_NAMES)[number], Mock<(...args: unknown[]) => Promise<unknown>>>

export const ok = <T>(data: T) => ({ status: 'ok' as const, data })

export const fail = (code: string, message = code, details?: unknown) => ({
  status: 'error' as const,
  error: { code, message, ...(details === undefined ? {} : { details }) },
})

/**
 * Forgets every call, script and listener, then gives the quiet defaults: no games, no sessions, no settings, no
 * SGDB API key.
 */
export function resetCore(): void {
  handlers.clear()
  for (const command of Object.values(commands)) command.mockReset()
  for (const event of Object.values(events)) event.listen.mockClear()
  commands.gamesList.mockResolvedValue(ok([]))
  commands.sessionsActive.mockResolvedValue(ok([]))
  commands.settingsGetAll.mockResolvedValue(ok({}))
  commands.secretsSgdbKeyStatus.mockResolvedValue(ok({ set: false, storage: null }))
}
