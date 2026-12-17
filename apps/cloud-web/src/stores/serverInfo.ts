// The server's public facts (`GET /api/v1/server-info`), loaded once at start. The guard reads `setup_required`, the
// banner reads `tls`, and the login page reads `registration_mode`.
import { reactive, readonly } from 'vue'
import type { ServerInfo } from '../api/bindings'
import { getServerInfo } from '../api/endpoints'
import { isApiError, type ApiError } from '../api/client'

interface State {
  info: ServerInfo | null
  /** Set while the last load failed. */
  error: ApiError | null
}

const state = reactive<State>({ info: null, error: null })
let pending: Promise<void> | null = null

/** Read-only for everyone else; the functions below change it. */
export const serverInfoState = readonly(state) as Readonly<State>

async function fetchInfo(): Promise<void> {
  try {
    state.info = await getServerInfo()
    state.error = null
  } catch (thrown) {
    if (!isApiError(thrown)) throw thrown
    state.error = thrown
  }
}

/** Loads the info once. A failed load is tried again by the next call. */
export function loadServerInfo(): Promise<void> {
  if (state.info !== null) return Promise.resolve()
  pending ??= fetchInfo().finally(() => {
    pending = null
  })
  return pending
}

/** Changes what the page learned itself: the setup is done, or an admin changed the registration mode. */
export function patchServerInfo(patch: Partial<ServerInfo>): void {
  if (state.info) state.info = { ...state.info, ...patch }
}

/** For tests. */
export function resetServerInfo(): void {
  state.info = null
  state.error = null
  pending = null
}
