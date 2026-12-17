// The logged-in user (`GET /api/v1/me`). A 401 means "logged out", not an error. The server decides every
// permission again; this store only lets the UI show what the user can do.
import { reactive, readonly } from 'vue'
import type { User } from '../api/bindings'
import { getMe } from '../api/endpoints'
import { isApiError } from '../api/client'

interface State {
  user: User | null
  /** `true` once `GET /me` has answered (or the user logged in), so the guard asks only once. */
  loaded: boolean
}

const state = reactive<State>({ user: null, loaded: false })
let pending: Promise<void> | null = null

/** Read-only for everyone else; the functions below change it. */
export const sessionState = readonly(state) as Readonly<State>

async function fetchMe(): Promise<void> {
  try {
    state.user = await getMe()
    state.loaded = true
  } catch (thrown) {
    if (!isApiError(thrown)) throw thrown
    if (thrown.code === 'auth.unauthenticated') {
      state.user = null
      state.loaded = true
    }
    // Any other error (no network, a server error) leaves `loaded` false, so the next navigation asks again.
  }
}

/** Reads the session once. */
export function ensureSession(): Promise<void> {
  if (state.loaded) return Promise.resolve()
  pending ??= fetchMe().finally(() => {
    pending = null
  })
  return pending
}

/** After a login, a registration or the setup: the answer holds the user. */
export function setUser(user: User): void {
  state.user = user
  state.loaded = true
}

/** The session is over: after a logout, a revoked session or a 401. */
export function clearSession(): void {
  state.user = null
  state.loaded = true
}

/** The user chose a new password. */
export function passwordChanged(): void {
  if (state.user) state.user = { ...state.user, must_change_password: false }
}

/** A call answered `auth.password_change_required`. */
export function requirePasswordChange(): void {
  if (state.user) state.user = { ...state.user, must_change_password: true }
}

export const hasPermission = (user: User | null, permission: string): boolean =>
  user?.permissions.includes(permission) ?? false

/** For tests. */
export function resetSession(): void {
  state.user = null
  state.loaded = false
  pending = null
}
