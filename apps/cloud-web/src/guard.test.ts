import { describe, expect, it } from 'vitest'
import { admin, serverInfo, user } from './test/fixtures'
import { adminHome, decide, type GuardState } from './guard'

const noUser: GuardState = { info: serverInfo(), user: null }
const member: GuardState = { info: serverInfo(), user: user() }
const mustChange: GuardState = { info: serverInfo(), user: user({ must_change_password: true }) }
const root: GuardState = { info: serverInfo(), user: admin() }
const settingsOnly: GuardState = {
  info: serverInfo(),
  user: user({ roles: ['settings'], permissions: ['server.settings'] }),
}
const needsSetup: GuardState = { info: serverInfo({ setup_required: true }), user: null }
const unknownInfo: GuardState = { info: null, user: null }

type Name = Parameters<typeof decide>[0]

describe('the guard decides', () => {
  // [state, route, what happens: true is "go on", a name is "redirect there"]
  const table: [string, GuardState, Name, true | string][] = [
    // The setup is due: the setup page is the only page.
    ['setup due, setup', needsSetup, 'setup', true],
    ['setup due, login', needsSetup, 'login', 'setup'],
    ['setup due, register', needsSetup, 'register', 'setup'],
    ['setup due, invite', needsSetup, 'invite', 'setup'],
    ['setup due, profile', needsSetup, 'profile', 'setup'],
    ['setup due, home', needsSetup, 'home', 'setup'],
    ['setup due, unknown page', needsSetup, 'notFound', 'setup'],
    // The setup is done: nobody needs the page.
    ['setup done, setup, logged out', noUser, 'setup', 'login'],
    ['setup done, setup, logged in', member, 'setup', 'profile'],
    ['server info missing, setup', unknownInfo, 'setup', 'login'],
    // Logged out: only the public pages.
    ['logged out, login', noUser, 'login', true],
    ['logged out, register', noUser, 'register', true],
    ['logged out, invite', noUser, 'invite', true],
    ['logged out, unknown page', noUser, 'notFound', true],
    ['logged out, home', noUser, 'home', 'login'],
    ['logged out, profile', noUser, 'profile', 'login'],
    ['logged out, change password', noUser, 'changePassword', 'login'],
    ['logged out, admin users', noUser, 'adminUsers', 'login'],
    ['logged out, admin invites', noUser, 'adminInvites', 'login'],
    ['logged out, admin settings', noUser, 'adminSettings', 'login'],
    // Logged in.
    ['logged in, home', member, 'home', 'games'],
    ['logged in, games', member, 'games', true],
    ['logged in, game', member, 'game', true],
    ['logged in, sessions', member, 'sessions', true],
    ['logged in, stats', member, 'stats', true],
    ['logged in, devices', member, 'devices', true],
    ['logged out, games', noUser, 'games', 'login'],
    ['logged out, devices', noUser, 'devices', 'login'],
    ['must change, games', mustChange, 'games', 'changePassword'],
    // The consent page reads its query first, then sends the visitor on by itself (ADR 0043).
    ['logged out, consent', noUser, 'oauthAuthorize', true],
    ['logged in, consent', member, 'oauthAuthorize', true],
    ['must change, consent', mustChange, 'oauthAuthorize', true],
    ['setup due, consent', needsSetup, 'oauthAuthorize', 'setup'],
    ['logged in, login', member, 'login', 'profile'],
    ['logged in, profile', member, 'profile', true],
    ['logged in, change password (voluntary)', member, 'changePassword', true],
    ['logged in, invite', member, 'invite', true],
    // The admin pages need their permissions.
    ['user, admin users', member, 'adminUsers', 'profile'],
    ['user, admin invites', member, 'adminInvites', 'profile'],
    ['user, admin settings', member, 'adminSettings', 'profile'],
    ['admin, admin users', root, 'adminUsers', true],
    ['admin, admin invites', root, 'adminInvites', true],
    ['admin, admin settings', root, 'adminSettings', true],
    ['server.settings only, admin users', settingsOnly, 'adminUsers', 'profile'],
    ['server.settings only, admin settings', settingsOnly, 'adminSettings', true],
    // A forced password change comes before everything that needs a login.
    ['must change, profile', mustChange, 'profile', 'changePassword'],
    ['must change, admin users', mustChange, 'adminUsers', 'changePassword'],
    ['must change, home', mustChange, 'home', 'games'],
    ['must change, change password', mustChange, 'changePassword', true],
    ['must change, unknown page', mustChange, 'notFound', true],
  ]

  it.each(table)('%s', (_, state, route, expected) => {
    expect(decide(route, state)).toEqual(expected === true ? true : { name: expected })
  })

  it('treats a missing route name as the unknown page', () => {
    expect(decide(null, noUser)).toBe(true)
  })

  it('follows redirects to a page that lets the visitor in (no loop)', () => {
    for (const [, state, route] of table) {
      let current: Name = route
      for (let hops = 0; hops < 5; hops++) {
        const decision = decide(current, state)
        if (decision === true) break
        current = decision.name
      }
      expect(decide(current, state), `${route} must settle`).toBe(true)
    }
  })
})

describe('adminHome', () => {
  it('points to the first admin page the user may open', () => {
    expect(adminHome(admin())).toBe('adminUsers')
    expect(adminHome(settingsOnly.user)).toBe('adminSettings')
    expect(adminHome(user())).toBeNull()
    expect(adminHome(null)).toBeNull()
  })
})
