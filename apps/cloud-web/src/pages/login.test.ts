import { describe, expect, it } from 'vitest'
import { alerts, button, fill, link, settle, text } from '../test/dom'
import { mountApp, setupApp, where } from '../test/app'
import { serverInfo, user } from '../test/fixtures'
import { apiError, json, mockApi } from '../test/fetch'

setupApp()

const loggedOut = {
  'GET /api/v1/server-info': json(serverInfo()),
  'GET /api/v1/me': apiError('auth.unauthenticated', 401),
}

async function submit(password = 'wrong password'): Promise<void> {
  await fill('Email', 'ada@example.com')
  await fill('Password', password)
  await button('Sign in').trigger('click')
  await settle()
}

describe('the login page', () => {
  it('sends a visitor who is not logged in to the login page', async () => {
    mockApi(loggedOut)
    await mountApp('/')
    expect(where()).toBe('/login')
    expect(text()).toContain('Sign in')
  })

  it('logs in with email and password, and goes to the profile', async () => {
    const api = mockApi({
      ...loggedOut,
      'POST /api/v1/auth/login': json(user()),
      'GET /api/v1/me/sessions': json([]),
    })
    await mountApp('/login')
    await submit('correct horse battery')
    const posts = api.to('POST /api/v1/auth/login')
    expect(posts).toHaveLength(1)
    expect(posts[0]!.body).toEqual({ email: 'ada@example.com', password: 'correct horse battery' })
    expect(posts[0]!.headers['X-GTT-CSRF']).toBe('1')
    expect(posts[0]!.credentials).toBe('same-origin')
    expect(where()).toBe('/profile')
  })

  it('says only "wrong email or password" for every failed login', async () => {
    mockApi({ ...loggedOut, 'POST /api/v1/auth/login': apiError('auth.invalid_credentials', 401) })
    await mountApp('/login')
    await submit()
    expect(alerts()).toEqual(['Wrong email or password.'])
    // A failed login is no "session is gone": the page stays.
    expect(where()).toBe('/login')
  })

  it('shows "too many attempts, try again in N s" from Retry-After on a 429', async () => {
    mockApi({
      ...loggedOut,
      'POST /api/v1/auth/login': apiError('rate_limited', 429, {
        headers: { 'Retry-After': '42' },
      }),
    })
    await mountApp('/login')
    await submit()
    expect(alerts()).toEqual(['Too many attempts. Try again in 42 s.'])
  })

  it('says that the server is busy when no hashing slot is free', async () => {
    mockApi({
      ...loggedOut,
      'POST /api/v1/auth/login': apiError('auth.busy', 429, { headers: { 'Retry-After': '1' } }),
    })
    await mountApp('/login')
    await submit()
    expect(alerts()).toEqual(['The server is busy. Try again in a moment.'])
  })

  it('says so when the server cannot be reached', async () => {
    const api = mockApi(loggedOut)
    await mountApp('/login')
    api.set('POST /api/v1/auth/login', () => {
      throw new TypeError('Failed to fetch')
    })
    await submit()
    expect(alerts().join(' ')).toContain('Cannot reach the server.')
  })

  it('links to registration only while it is open', async () => {
    mockApi({
      ...loggedOut,
      'GET /api/v1/server-info': json(serverInfo({ registration_mode: 'open' })),
    })
    await mountApp('/login')
    expect(link('Create one').attributes('href')).toBe('/register')
  })

  it('does not offer registration when it is closed or needs an invite', async () => {
    mockApi(loggedOut)
    await mountApp('/login')
    expect(text()).not.toContain('Create one')
    expect(text()).not.toContain('invite link')
  })

  it('sends a logged-in user from the login page to the profile', async () => {
    mockApi({
      'GET /api/v1/server-info': json(serverInfo()),
      'GET /api/v1/me': json(user()),
      'GET /api/v1/me/sessions': json([]),
    })
    await mountApp('/login')
    expect(where()).toBe('/profile')
  })
})

describe('the register page', () => {
  it('shows the form in open mode', async () => {
    mockApi({
      ...loggedOut,
      'GET /api/v1/server-info': json(serverInfo({ registration_mode: 'open' })),
    })
    await mountApp('/register')
    expect(text()).toContain('Create an account')
    expect(text()).toContain('Confirm password')
  })

  it('creates an account without a token in open mode', async () => {
    const api = mockApi({
      ...loggedOut,
      'GET /api/v1/server-info': json(serverInfo({ registration_mode: 'open' })),
      'POST /api/v1/auth/register': json(user(), 201),
      'GET /api/v1/me/sessions': json([]),
    })
    await mountApp('/register')
    await fill('Email', 'new@example.com')
    await fill('Username', 'newbie')
    await fill('Password', 'correct horse battery')
    await fill('Confirm password', 'correct horse battery')
    await button('Create account').trigger('click')
    await settle()
    expect(api.to('POST /api/v1/auth/register')[0]!.body).toEqual({
      email: 'new@example.com',
      username: 'newbie',
      password: 'correct horse battery',
    })
    expect(where()).toBe('/profile')
  })

  it('says that an invite is needed in invite mode, and that it is closed in closed mode', async () => {
    mockApi({
      ...loggedOut,
      'GET /api/v1/server-info': json(serverInfo({ registration_mode: 'invite' })),
    })
    await mountApp('/register')
    expect(text()).toContain('needs an invite link')
    expect(document.querySelector('form')).toBeNull()
  })

  it('says that registration is closed in closed mode', async () => {
    mockApi(loggedOut)
    await mountApp('/register')
    expect(text()).toContain('Registration is closed on this server.')
    expect(document.querySelector('form')).toBeNull()
  })
})
