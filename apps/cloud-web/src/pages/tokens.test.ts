// ADR 0041: the setup and invite pages take the token out of the address at once, keep it in memory, and send it
// only in a POST body.
import { describe, expect, it, vi } from 'vitest'
import { alerts, button, fill, field, settle, text } from '../test/dom'
import { mountApp, setupApp, where } from '../test/app'
import { admin, serverInfo, user } from '../test/fixtures'
import { apiError, json, mockApi } from '../test/fetch'

setupApp()

const TOKEN = 'tok_SECRET-0123456789abcdefghijklmnopqrstuvwxyzABCD'

async function fillAccount(): Promise<void> {
  await fill('Email', 'root@example.com')
  await fill('Username', 'root')
  await fill('Password', 'correct horse battery')
  await fill('Confirm password', 'correct horse battery')
}

/** Everything the page sent that could carry the token, as one text: URLs and headers (not the POST body). */
const outsideBody = (calls: { url: string; headers: Record<string, string> }[]): string =>
  JSON.stringify(calls.map((c) => [c.url, c.headers]))

describe('the setup page', () => {
  it('removes the token from the address on load, and sends it only in the POST body', async () => {
    const api = mockApi({
      'GET /api/v1/server-info': json(serverInfo({ setup_required: true })),
      'POST /api/v1/setup': json(admin(), 201),
      'GET /api/v1/me': json(admin()),
      'GET /api/v1/me/sessions': json([]),
    })
    const replaceState = vi.spyOn(window.history, 'replaceState')
    await mountApp(`/setup?token=${TOKEN}`)

    // The address has no token any more, and the page removed it with `history.replaceState`.
    expect(window.location.href).not.toContain('token')
    expect(window.location.href).not.toContain(TOKEN)
    expect(where()).toBe('/setup')
    expect(
      replaceState.mock.calls.some(([, , url]) => String(url) === '/setup'),
      'replaceState was called with the address without the query',
    ).toBe(true)
    expect(text()).toContain('Set up the server')
    // The token came with the link, so the page does not ask for it.
    expect(document.body.innerHTML).not.toContain(TOKEN)
    expect(() => field('Setup token')).toThrow('found 0')

    await fillAccount()
    await button('Create the admin account').trigger('click')
    await settle()

    const posts = api.to('POST /api/v1/setup')
    expect(posts).toHaveLength(1)
    expect(posts[0]!.url).toBe('/api/v1/setup')
    expect(posts[0]!.body).toEqual({
      token: TOKEN,
      email: 'root@example.com',
      username: 'root',
      password: 'correct horse battery',
    })
    expect(posts[0]!.headers['X-GTT-CSRF']).toBe('1')
    // No other call and no header carried the token, and the address never got it back.
    expect(outsideBody(api.calls)).not.toContain(TOKEN)
    expect(window.location.href).not.toContain(TOKEN)
    expect(api.unhandled).toEqual([])
    // The admin is logged in and the setup page is done.
    expect(where()).toBe('/profile')
  })

  it('asks for the token when the page is opened without one', async () => {
    const api = mockApi({
      'GET /api/v1/server-info': json(serverInfo({ setup_required: true })),
      'POST /api/v1/setup': json(admin(), 201),
      'GET /api/v1/me': json(admin()),
      'GET /api/v1/me/sessions': json([]),
    })
    await mountApp('/setup')
    await fill('Setup token', TOKEN)
    await fillAccount()
    await button('Create the admin account').trigger('click')
    await settle()
    expect(api.to('POST /api/v1/setup')[0]!.body).toMatchObject({ token: TOKEN })
    expect(outsideBody(api.calls)).not.toContain(TOKEN)
  })

  it('checks the password and its confirmation before it sends anything', async () => {
    const api = mockApi({ 'GET /api/v1/server-info': json(serverInfo({ setup_required: true })) })
    await mountApp(`/setup?token=${TOKEN}`)
    await fill('Email', 'root@example.com')
    await fill('Username', 'root')
    await fill('Password', 'too short')
    await fill('Confirm password', 'too short')
    await button('Create the admin account').trigger('click')
    await settle()
    expect(text()).toContain('The password needs at least 12 characters.')
    expect(field('Password').attributes('aria-invalid')).toBe('true')

    await fill('Password', 'correct horse battery')
    await fill('Confirm password', 'something else entirely')
    await button('Create the admin account').trigger('click')
    await settle()
    expect(text()).toContain('The two passwords do not match.')
    expect(field('Confirm password').attributes('aria-invalid')).toBe('true')
    expect(api.to('POST /api/v1/setup')).toHaveLength(0)
  })

  it('shows the field codes of the server next to their fields, and the focus goes to the first', async () => {
    mockApi({
      'GET /api/v1/server-info': json(serverInfo({ setup_required: true })),
      'POST /api/v1/setup': apiError('validation.failed', 422, {
        details: {
          email: 'validation.email_invalid',
          username: 'validation.username_too_short',
        },
      }),
    })
    await mountApp(`/setup?token=${TOKEN}`)
    await fillAccount()
    await button('Create the admin account').trigger('click')
    await settle()
    const email = field('Email')
    expect(email.attributes('aria-invalid')).toBe('true')
    expect(email.attributes('aria-describedby')).toBeTruthy()
    expect(alerts()).toContain('Enter a valid email address, like name@example.com.')
    expect(alerts()).toContain('The username needs at least 3 characters.')
    expect(document.activeElement).toBe(email.element)
  })

  it('says in plain words that the token is not valid', async () => {
    mockApi({
      'GET /api/v1/server-info': json(serverInfo({ setup_required: true })),
      'POST /api/v1/setup': apiError('setup.invalid_token', 403),
    })
    await mountApp(`/setup?token=${TOKEN}`)
    await fillAccount()
    await button('Create the admin account').trigger('click')
    await settle()
    expect(alerts().join(' ')).toContain('The setup link is not valid, or it has expired.')
  })

  it('sends a visitor to the login page when the server is already set up, and drops the token', async () => {
    mockApi({
      'GET /api/v1/server-info': json(serverInfo({ setup_required: false })),
      'GET /api/v1/me': apiError('auth.unauthenticated', 401),
    })
    await mountApp(`/setup?token=${TOKEN}`)
    expect(where()).toBe('/login')
    expect(window.location.href).not.toContain(TOKEN)
  })

  it('sends every other page to the setup page while the setup is due', async () => {
    mockApi({ 'GET /api/v1/server-info': json(serverInfo({ setup_required: true })) })
    await mountApp('/profile')
    expect(where()).toBe('/setup')
    expect(text()).toContain('Set up the server')
  })
})

const registerApi = () =>
  mockApi({
    'GET /api/v1/server-info': json(serverInfo({ registration_mode: 'invite' })),
    'GET /api/v1/me': apiError('auth.unauthenticated', 401),
    'POST /api/v1/auth/register': json(user({ username: 'newbie' }), 201),
    'GET /api/v1/me/sessions': json([]),
  })

describe('the invite page', () => {
  it('removes the token from the address on load, and sends it only in the POST body', async () => {
    const api = registerApi()
    const replaceState = vi.spyOn(window.history, 'replaceState')
    await mountApp(`/invite?token=${TOKEN}`)

    expect(window.location.href).not.toContain('token')
    expect(where()).toBe('/invite')
    expect(replaceState.mock.calls.some(([, , url]) => String(url) === '/invite')).toBe(true)
    expect(document.body.innerHTML).not.toContain(TOKEN)
    expect(() => field('Invite token')).toThrow('found 0')

    await fill('Email', 'new@example.com')
    await fill('Username', 'newbie')
    await fill('Password', 'correct horse battery')
    await fill('Confirm password', 'correct horse battery')
    await button('Create account').trigger('click')
    await settle()

    const posts = api.to('POST /api/v1/auth/register')
    expect(posts).toHaveLength(1)
    expect(posts[0]!.url).toBe('/api/v1/auth/register')
    expect(posts[0]!.body).toEqual({
      email: 'new@example.com',
      username: 'newbie',
      password: 'correct horse battery',
      invite_token: TOKEN,
    })
    expect(posts[0]!.headers['X-GTT-CSRF']).toBe('1')
    expect(outsideBody(api.calls)).not.toContain(TOKEN)
    expect(window.location.href).not.toContain(TOKEN)
    expect(where()).toBe('/profile')
  })

  it('asks for the token when the page is opened without one', async () => {
    const api = registerApi()
    await mountApp('/invite')
    await fill('Invite token', TOKEN)
    await fill('Email', 'new@example.com')
    await fill('Username', 'newbie')
    await fill('Password', 'correct horse battery')
    await fill('Confirm password', 'correct horse battery')
    await button('Create account').trigger('click')
    await settle()
    expect(api.to('POST /api/v1/auth/register')[0]!.body).toMatchObject({ invite_token: TOKEN })
    expect(outsideBody(api.calls)).not.toContain(TOKEN)
  })

  it('says in plain words that the invite is not valid', async () => {
    const api = registerApi()
    api.set('POST /api/v1/auth/register', apiError('invite.invalid', 403))
    await mountApp(`/invite?token=${TOKEN}`)
    await fill('Email', 'new@example.com')
    await fill('Username', 'newbie')
    await fill('Password', 'correct horse battery')
    await fill('Confirm password', 'correct horse battery')
    await button('Create account').trigger('click')
    await settle()
    expect(alerts().join(' ')).toContain('This invite link is not valid.')
  })

  it('shows a taken email next to the email field', async () => {
    const api = registerApi()
    api.set('POST /api/v1/auth/register', apiError('users.email_taken', 409))
    await mountApp(`/invite?token=${TOKEN}`)
    await fill('Email', 'new@example.com')
    await fill('Username', 'newbie')
    await fill('Password', 'correct horse battery')
    await fill('Confirm password', 'correct horse battery')
    await button('Create account').trigger('click')
    await settle()
    expect(field('Email').attributes('aria-invalid')).toBe('true')
    expect(alerts()).toEqual(['This email is already in use.'])
  })
})
