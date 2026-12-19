// ADR 0043, ADR 0048: the consent page of desktop pairing.
import { flushPromises } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { leave, PENDING_KEY, PENDING_MAX_AGE_MS } from '../oauth'
import { mountApp, setupApp, where } from '../test/app'
import { alerts, button, fill, field, hasButton, settle, statuses, text } from '../test/dom'
import { apiError, json, mockApi, noContent } from '../test/fetch'
import { serverInfo, user } from '../test/fixtures'

setupApp()

beforeEach(() => {
  window.sessionStorage.clear()
})

const REDIRECT_URI = 'http://127.0.0.1:49152/cb'
const CHALLENGE = 'E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM'
const STATE = 'af0ifjsldkj-AbCdEf_0123'

const QUERY = {
  response_type: 'code',
  client_id: 'gtt-desktop',
  redirect_uri: REDIRECT_URI,
  code_challenge: CHALLENGE,
  code_challenge_method: 'S256',
  state: STATE,
  device_name: 'Desk PC',
}

const search = (over: Record<string, string | null> = {}): string => {
  const params = new URLSearchParams()
  for (const [key, value] of Object.entries({ ...QUERY, ...over })) {
    if (value !== null) params.set(key, value)
  }
  return `?${params}`
}

const loggedOut = {
  'GET /api/v1/server-info': json(serverInfo()),
  'GET /api/v1/me': apiError('auth.unauthenticated', 401),
}
const loggedIn = {
  'GET /api/v1/server-info': json(serverInfo()),
  'GET /api/v1/me': json(user()),
}

const approved = `${REDIRECT_URI}?code=c0de&state=${STATE}`
const denied = `${REDIRECT_URI}?error=access_denied&state=${STATE}`

/** Replaces the real `location.assign`, which jsdom cannot do. */
const spyLeave = () => vi.spyOn(leave, 'to').mockImplementation(() => {})

const authorizeBody = (over: Record<string, string> = {}) => ({
  client_id: 'gtt-desktop',
  redirect_uri: REDIRECT_URI,
  code_challenge: CHALLENGE,
  code_challenge_method: 'S256',
  state: STATE,
  device_name: 'Desk PC',
  decision: 'approve',
  ...over,
})

async function signIn(): Promise<void> {
  await fill('Email', 'ada@example.com')
  await fill('Password', 'correct horse battery')
  await button('Sign in').trigger('click')
  await settle()
}

describe('the consent page', () => {
  it('stores the request and sends a visitor who is not logged in to the login page', async () => {
    const api = mockApi(loggedOut)
    await mountApp(`/oauth/authorize${search()}`)
    expect(where()).toBe('/login')
    const stored = new URLSearchParams(window.sessionStorage.getItem(PENDING_KEY) ?? '')
    const savedAt = Number(stored.get('saved_at'))
    expect(Math.abs(Date.now() - savedAt)).toBeLessThan(60_000)
    stored.delete('saved_at')
    expect(Object.fromEntries(stored)).toEqual(QUERY)
    expect(window.location.href).not.toContain(STATE)
    expect(api.to('POST /api/v1/oauth/authorize')).toHaveLength(0)
  })

  it('comes back after the login with exactly the seven keys, and never makes a path of the stored text', async () => {
    const leaveTo = spyLeave()
    const api = mockApi({
      ...loggedOut,
      'POST /api/v1/auth/login': json(user()),
      'POST /api/v1/oauth/authorize': json({ redirect_to: approved }),
    })
    await mountApp(`/oauth/authorize${search({ extra: '//evil.example' })}`)
    expect(where()).toBe('/login')
    // Someone tampered with the stored text: an extra key, and a value that looks like a path.
    window.sessionStorage.setItem(
      PENDING_KEY,
      `${search().slice(1)}&next=//evil.example&redirect=https://evil.example/&saved_at=${Date.now()}`,
    )
    await signIn()

    expect(where()).toBe('/oauth/authorize')
    expect(window.location.href).not.toContain('evil')
    expect(text()).toContain('Connect Desk PC?')
    await button('Approve').trigger('click')
    await settle()
    const posts = api.to('POST /api/v1/oauth/authorize')
    expect(posts).toHaveLength(1)
    expect(posts[0]!.body).toEqual(authorizeBody())
    expect(leaveTo).toHaveBeenCalledExactlyOnceWith(approved)
    expect(window.sessionStorage.getItem(PENDING_KEY)).toBeNull()
  })

  it('shows "not valid" for a stored request that is not a valid query, and never redirects', async () => {
    const leaveTo = spyLeave()
    const api = mockApi({ ...loggedOut, 'POST /api/v1/auth/login': json(user()) })
    await mountApp(`/oauth/authorize${search()}`)
    window.sessionStorage.setItem(PENDING_KEY, '//evil.example/?redirect_uri=x')
    await signIn()
    // `hasPending` reads the stored text with the same checks: it is no request, so the login goes to the profile.
    expect(where()).toBe('/profile')
    expect(leaveTo).not.toHaveBeenCalled()
    expect(api.to('POST /api/v1/oauth/authorize')).toHaveLength(0)
  })

  it('drops a stored request older than 10 minutes, the lifetime of the desktop listener', async () => {
    const leaveTo = spyLeave()
    const api = mockApi({ ...loggedOut, 'POST /api/v1/auth/login': json(user()) })
    const start = Date.now()
    await mountApp(`/oauth/authorize${search()}`)
    expect(where()).toBe('/login')
    expect(window.sessionStorage.getItem(PENDING_KEY)).not.toBeNull()
    vi.spyOn(Date, 'now').mockReturnValue(start + PENDING_MAX_AGE_MS + 60_000)
    await signIn()
    expect(where()).toBe('/profile')
    expect(window.sessionStorage.getItem(PENDING_KEY)).toBeNull()
    expect(leaveTo).not.toHaveBeenCalled()
    expect(api.to('POST /api/v1/oauth/authorize')).toHaveLength(0)
  })

  it('keeps a stored request younger than 10 minutes', async () => {
    mockApi({ ...loggedOut, 'POST /api/v1/auth/login': json(user()) })
    const start = Date.now()
    await mountApp(`/oauth/authorize${search()}`)
    vi.spyOn(Date, 'now').mockReturnValue(start + PENDING_MAX_AGE_MS - 60_000)
    await signIn()
    expect(where()).toBe('/oauth/authorize')
    expect(text()).toContain('Connect Desk PC?')
  })

  const undated: [string, string][] = [
    ['no save time', ''],
    ['two save times', '&saved_at=1&saved_at=2'],
    ['a save time that is no number', '&saved_at=soon'],
    ['a save time in the future', `&saved_at=${Date.now() + 3_600_000}`],
  ]
  it.each(undated)('drops a stored request with %s', async (_, extra) => {
    mockApi(loggedIn)
    window.sessionStorage.setItem(PENDING_KEY, `${search().slice(1)}${extra}`)
    await mountApp('/oauth/authorize')
    expect(alerts()[0]).toContain('This connection request is not valid')
    expect(document.querySelectorAll('main button')).toHaveLength(0)
    expect(window.sessionStorage.getItem(PENDING_KEY)).toBeNull()
  })

  it('drops the stored request at logout', async () => {
    mockApi({ ...loggedIn, 'POST /api/v1/auth/logout': noContent() })
    await mountApp(`/oauth/authorize${search()}`)
    expect(window.sessionStorage.getItem(PENDING_KEY)).not.toBeNull()
    await button('Log out').trigger('click')
    await settle()
    expect(where()).toBe('/login')
    expect(window.sessionStorage.getItem(PENDING_KEY)).toBeNull()
  })

  it('removes the query from the address on load', async () => {
    mockApi(loggedIn)
    const replaceState = vi.spyOn(window.history, 'replaceState')
    await mountApp(`/oauth/authorize${search()}`)
    expect(where()).toBe('/oauth/authorize')
    expect(window.location.href).not.toContain(STATE)
    expect(window.location.href).not.toContain(CHALLENGE)
    expect(replaceState.mock.calls.some(([, , url]) => String(url) === '/oauth/authorize')).toBe(
      true,
    )
  })

  it('shows the device, the account and "this computer" with the port, and no link to it', async () => {
    mockApi(loggedIn)
    await mountApp(`/oauth/authorize${search({ device_name: '  <b>Desk PC</b>  ' })}`)
    expect(text()).toContain('Connect <b>Desk PC</b>?')
    expect(document.querySelector('main b')).toBeNull()
    expect(text()).toContain('ada')
    expect(text()).toContain('this computer')
    expect(text()).toContain('49152')
    expect(document.querySelector('main a[href*="127.0.0.1"]')).toBeNull()
    expect(document.body.innerHTML).not.toContain(REDIRECT_URI)
    expect((field('Device name').element as HTMLInputElement).value).toBe('<b>Desk PC</b>')
    expect(hasButton('Approve')).toBe(true)
    expect(hasButton('Deny')).toBe(true)
  })

  const malformed: [string, Record<string, string | null>][] = [
    ['response_type token', { response_type: 'token' }],
    ['method plain', { code_challenge_method: 'plain' }],
    ['missing state', { state: null }],
    ['short state', { state: 'abc' }],
    ['redirect_uri to another host', { redirect_uri: 'http://evil.example:49152/cb' }],
    ['redirect_uri with a path', { redirect_uri: 'http://127.0.0.1:49152/other' }],
    ['redirect_uri with a leading zero', { redirect_uri: 'http://127.0.0.1:049152/cb' }],
    ['redirect_uri with a big port', { redirect_uri: 'http://127.0.0.1:65536/cb' }],
    ['redirect_uri over https', { redirect_uri: 'https://127.0.0.1:49152/cb' }],
    ['another client', { client_id: 'evil' }],
    ['short challenge', { code_challenge: 'abc' }],
    ['missing device name', { device_name: null }],
  ]
  it.each(malformed)(
    'refuses a malformed request (%s): error, no buttons, no call',
    async (_, over) => {
      const leaveTo = spyLeave()
      const api = mockApi(loggedIn)
      await mountApp(`/oauth/authorize${search(over)}`)
      expect(where()).toBe('/oauth/authorize')
      expect(alerts()[0]).toContain('This connection request is not valid')
      expect(document.querySelectorAll('main button')).toHaveLength(0)
      expect(api.to('POST /api/v1/oauth/authorize')).toHaveLength(0)
      expect(leaveTo).not.toHaveBeenCalled()
      expect(window.sessionStorage.getItem(PENDING_KEY)).toBeNull()
    },
  )

  it('refuses a malformed request without asking for a login', async () => {
    mockApi(loggedOut)
    await mountApp(`/oauth/authorize${search({ response_type: 'token' })}`)
    expect(where()).toBe('/oauth/authorize')
    expect(alerts()[0]).toContain('This connection request is not valid')
    expect(window.sessionStorage.getItem(PENDING_KEY)).toBeNull()
  })

  it('refuses a request with a repeated key', async () => {
    mockApi(loggedIn)
    await mountApp(`/oauth/authorize${search()}&state=${STATE}x`)
    expect(alerts()[0]).toContain('This connection request is not valid')
    expect(document.querySelectorAll('main button')).toHaveLength(0)
  })

  it('shows "not valid" when opened with no request at all', async () => {
    mockApi(loggedIn)
    await mountApp('/oauth/authorize')
    expect(alerts()[0]).toContain('This connection request is not valid')
    expect(document.querySelectorAll('main button')).toHaveLength(0)
  })

  it('approves: sends the exact body with the CSRF header, then goes to redirect_to', async () => {
    const leaveTo = spyLeave()
    const api = mockApi({
      ...loggedIn,
      'POST /api/v1/oauth/authorize': json({ redirect_to: approved }),
    })
    await mountApp(`/oauth/authorize${search()}`)
    await button('Approve').trigger('click')
    await settle()
    const posts = api.to('POST /api/v1/oauth/authorize')
    expect(posts).toHaveLength(1)
    expect(posts[0]!.url).toBe('/api/v1/oauth/authorize')
    expect(posts[0]!.body).toEqual(authorizeBody())
    expect(posts[0]!.headers['X-GTT-CSRF']).toBe('1')
    expect(posts[0]!.credentials).toBe('same-origin')
    expect(leaveTo).toHaveBeenCalledExactlyOnceWith(approved)
    expect(statuses().join(' ')).toContain(
      'You can close this tab and return to GameplayTimeTracker.',
    )
    expect(hasButton('Approve')).toBe(false)
    expect(api.unhandled).toEqual([])
  })

  it('denies: sends decision deny, then goes to redirect_to', async () => {
    const leaveTo = spyLeave()
    const api = mockApi({
      ...loggedIn,
      'POST /api/v1/oauth/authorize': json({ redirect_to: denied }),
    })
    await mountApp(`/oauth/authorize${search()}`)
    await button('Deny').trigger('click')
    await settle()
    const posts = api.to('POST /api/v1/oauth/authorize')
    expect(posts).toHaveLength(1)
    expect(posts[0]!.body).toEqual(authorizeBody({ decision: 'deny' }))
    expect(leaveTo).toHaveBeenCalledExactlyOnceWith(denied)
    expect(statuses().join(' ')).toContain('You can close this tab')
  })

  const unexpected = [
    'https://evil.example/?code=c0de',
    'http://127.0.0.1:49152/cb.evil.example/?code=c0de',
    'http://127.0.0.1:49152/cbx?code=c0de',
    'http://127.0.0.1:4915/cb?code=c0de',
    'http://[::1]:49152/cb?code=c0de',
    REDIRECT_URI,
    `//evil.example/${REDIRECT_URI}?code=c0de`,
  ]
  it.each(unexpected)(
    'refuses a redirect_to that does not start with the redirect_uri and "?": %s',
    async (to) => {
      const leaveTo = spyLeave()
      mockApi({ ...loggedIn, 'POST /api/v1/oauth/authorize': json({ redirect_to: to }) })
      await mountApp(`/oauth/authorize${search()}`)
      await button('Approve').trigger('click')
      await settle()
      expect(leaveTo).not.toHaveBeenCalled()
      expect(alerts().join(' ')).toContain('unexpected address')
      expect(hasButton('Approve')).toBe(false)
    },
  )

  it('refuses an answer without redirect_to', async () => {
    const leaveTo = spyLeave()
    mockApi({ ...loggedIn, 'POST /api/v1/oauth/authorize': json({}) })
    await mountApp(`/oauth/authorize${search()}`)
    await button('Approve').trigger('click')
    await settle()
    expect(leaveTo).not.toHaveBeenCalled()
    expect(alerts().join(' ')).toContain('unexpected address')
  })

  it('sends the edited device name trimmed', async () => {
    spyLeave()
    const api = mockApi({
      ...loggedIn,
      'POST /api/v1/oauth/authorize': json({ redirect_to: approved }),
    })
    await mountApp(`/oauth/authorize${search()}`)
    await fill('Device name', '   Living room PC  ')
    expect(text()).toContain('Connect Living room PC?')
    await button('Approve').trigger('click')
    await settle()
    expect(api.to('POST /api/v1/oauth/authorize')[0]!.body).toEqual(
      authorizeBody({ device_name: 'Living room PC' }),
    )
  })

  it('checks the device name before it asks the server', async () => {
    const leaveTo = spyLeave()
    const api = mockApi(loggedIn)
    await mountApp(`/oauth/authorize${search()}`)
    await fill('Device name', '   ')
    await button('Approve').trigger('click')
    await settle()
    expect(alerts()).toEqual(['This field is required.'])
    await fill('Device name', 'x'.repeat(65))
    await button('Approve').trigger('click')
    await settle()
    expect(field('Device name').attributes('aria-invalid')).toBe('true')
    await fill('Device name', 'PC\u202e')
    await button('Approve').trigger('click')
    await settle()
    expect(field('Device name').attributes('aria-invalid')).toBe('true')
    expect(api.to('POST /api/v1/oauth/authorize')).toHaveLength(0)
    expect(leaveTo).not.toHaveBeenCalled()
  })

  it('shows a device name error of the server next to the field, and lets the user try again', async () => {
    const leaveTo = spyLeave()
    mockApi({
      ...loggedIn,
      'POST /api/v1/oauth/authorize': apiError('validation.failed', 422, {
        details: { device_name: 'validation.display_name_invalid' },
      }),
    })
    await mountApp(`/oauth/authorize${search()}`)
    await button('Approve').trigger('click')
    await settle()
    expect(field('Device name').attributes('aria-invalid')).toBe('true')
    expect(hasButton('Approve')).toBe(true)
    expect(leaveTo).not.toHaveBeenCalled()
  })

  it('shows "not valid" with no buttons when the server refuses a protocol field', async () => {
    const leaveTo = spyLeave()
    mockApi({
      ...loggedIn,
      'POST /api/v1/oauth/authorize': apiError('validation.failed', 422, {
        details: { redirect_uri: 'validation.invalid_body' },
      }),
    })
    await mountApp(`/oauth/authorize${search()}`)
    await button('Approve').trigger('click')
    await settle()
    expect(alerts()[0]).toContain('This connection request is not valid')
    expect(document.querySelectorAll('main button')).toHaveLength(0)
    expect(leaveTo).not.toHaveBeenCalled()
    expect(window.sessionStorage.getItem(PENDING_KEY)).toBeNull()
  })

  it('shows the rate limit', async () => {
    const leaveTo = spyLeave()
    mockApi({
      ...loggedIn,
      'POST /api/v1/oauth/authorize': apiError('rate_limited', 429, {
        headers: { 'Retry-After': '30' },
      }),
    })
    await mountApp(`/oauth/authorize${search()}`)
    await button('Approve').trigger('click')
    await settle()
    expect(alerts()).toEqual(['Too many attempts. Try again in 30 s.'])
    expect(hasButton('Approve')).toBe(true)
    expect(leaveTo).not.toHaveBeenCalled()
  })

  it('goes to the change-password page on 403, keeps the request, and comes back after the change', async () => {
    const leaveTo = spyLeave()
    const api = mockApi({
      ...loggedIn,
      'POST /api/v1/oauth/authorize': apiError('auth.password_change_required', 403),
      'POST /api/v1/me/password': { status: 204 },
    })
    await mountApp(`/oauth/authorize${search()}`)
    await button('Approve').trigger('click')
    await settle()
    await vi.waitFor(() => expect(where()).toBe('/change-password'))
    expect(leaveTo).not.toHaveBeenCalled()
    expect(window.sessionStorage.getItem(PENDING_KEY)).not.toBeNull()

    api.set('POST /api/v1/oauth/authorize', json({ redirect_to: approved }))
    await fill('Temporary password', 'temporary-password-1')
    await fill('New password', 'a brand new password')
    await fill('Confirm new password', 'a brand new password')
    await button('Change password').trigger('click')
    await settle()
    expect(where()).toBe('/oauth/authorize')
    await button('Approve').trigger('click')
    await settle()
    expect(leaveTo).toHaveBeenCalledExactlyOnceWith(approved)
  })

  it('sends a user who must change the password to that page first, then back', async () => {
    mockApi({
      'GET /api/v1/server-info': json(serverInfo()),
      'GET /api/v1/me': json(user({ must_change_password: true })),
    })
    await mountApp(`/oauth/authorize${search()}`)
    expect(where()).toBe('/change-password')
    expect(window.sessionStorage.getItem(PENDING_KEY)).not.toBeNull()
  })

  it('disables both buttons while the request runs, and sends one decision only', async () => {
    const leaveTo = spyLeave()
    const api = mockApi({
      ...loggedIn,
      'POST /api/v1/oauth/authorize': json({ redirect_to: approved }),
    })
    const mocked = globalThis.fetch
    const gated: { release?: () => void } = {}
    const gate = new Promise<void>((resolve) => {
      gated.release = resolve
    })
    vi.stubGlobal('fetch', async (input: RequestInfo | URL, init?: RequestInit) => {
      if (String(input).includes('/oauth/authorize')) await gate
      return mocked(input, init)
    })
    await mountApp(`/oauth/authorize${search()}`)
    await button('Approve').trigger('click')
    await flushPromises()
    expect((button('Approve').element as HTMLButtonElement).disabled).toBe(true)
    expect((button('Deny').element as HTMLButtonElement).disabled).toBe(true)
    await button('Approve').trigger('click')
    await button('Deny').trigger('click')
    gated.release?.()
    await settle()
    expect(api.to('POST /api/v1/oauth/authorize')).toHaveLength(1)
    expect(leaveTo).toHaveBeenCalledOnce()
  })
})
