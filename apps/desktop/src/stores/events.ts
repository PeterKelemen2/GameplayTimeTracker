import type { UnlistenFn } from '@tauri-apps/api/event'

/**
 * Waits for event listeners to register, and gives one function that removes them all. Register listeners
 * before the first load, so that an event that arrives while the load runs is not missed.
 * A registration that fails is logged and skipped: the UI then shows the data it loaded, without live updates.
 */
export async function listenAll(registrations: Promise<UnlistenFn>[]): Promise<() => void> {
  const unlisteners: UnlistenFn[] = []
  for (const result of await Promise.allSettled(registrations)) {
    if (result.status === 'fulfilled') unlisteners.push(result.value)
    else console.error('Cannot listen to a core event', result.reason)
  }
  return () => {
    for (const unlisten of unlisteners) unlisten()
  }
}
