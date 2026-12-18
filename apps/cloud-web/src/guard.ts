// The router guard (ADR 0041). It decides where a navigation goes from two facts: the server's info (is the setup
// still due?) and the session (who is logged in, must they change the password, what may they do). It is a
// convenience: the UI shows only what the user can do. The server enforces every rule again.
import type { Router } from '@gtt/ui/router'
import type { ServerInfo, User } from './api/bindings'
import type { routes } from './routes'
import { loadServerInfo, serverInfoState } from './stores/serverInfo'
import { ensureSession, hasPermission, sessionState } from './stores/session'

type Name = keyof typeof routes
/** A redirect goes to a page without params; the game page needs an ID. */
export type Decision = true | { name: Exclude<Name, 'game'> }

export interface GuardState {
  info: ServerInfo | null
  user: User | null
}

/**
 * Pages that anyone may open, logged in or not. The consent page is one: it must read its query before anything
 * else, and then sends a visitor who is not logged in (or must change the password) on by itself (ADR 0043).
 */
const PUBLIC: ReadonlySet<Name> = new Set([
  'login',
  'register',
  'invite',
  'notFound',
  'oauthAuthorize',
])

/** The permission that each admin page needs. */
const ADMIN_PERMISSION: Partial<Record<Name, string>> = {
  adminUsers: 'users.manage',
  adminInvites: 'users.manage',
  adminSettings: 'server.settings',
}

/** The first admin page the user may open, or `null` when they have no admin page. */
export function adminHome(user: User | null): 'adminUsers' | 'adminSettings' | null {
  if (hasPermission(user, 'users.manage')) return 'adminUsers'
  if (hasPermission(user, 'server.settings')) return 'adminSettings'
  return null
}

/** Where a navigation to `to` goes. The router asks again for a redirect, so a decision can take several hops. */
export function decide(to: Name | null, { info, user }: GuardState): Decision {
  const name = to ?? 'notFound'
  // No user exists yet: the setup page is the only page.
  if (info?.setup_required) return name === 'setup' ? true : { name: 'setup' }
  // The setup is done (or its state is unknown): nobody needs the page.
  if (name === 'setup') return { name: user ? 'profile' : 'login' }
  // `/` has no page of its own.
  if (name === 'home') return { name: user ? 'games' : 'login' }
  if (name === 'login' && user) return { name: 'profile' }
  if (PUBLIC.has(name)) return true
  if (!user) return { name: 'login' }
  if (user.must_change_password && name !== 'changePassword') return { name: 'changePassword' }
  const needed = ADMIN_PERMISSION[name]
  if (needed !== undefined && !hasPermission(user, needed)) return { name: 'profile' }
  return true
}

/** Loads what the decision needs (once), then decides. */
export function installGuard(router: Router<typeof routes>): void {
  router.beforeEach(async (to) => {
    await loadServerInfo()
    // With no user on the server there is no session to ask about.
    if (!serverInfoState.info?.setup_required) await ensureSession()
    return decide(to.name, { info: serverInfoState.info, user: sessionState.user })
  })
}
