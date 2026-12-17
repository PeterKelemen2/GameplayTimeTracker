// The forced password change (ADR 0037, ADR 0038): the user has a temporary password, and nothing else works until
// they choose a new one. The guard and the API client both send them to the change-password page.
import { describe, expect, it, vi } from 'vitest'
import { alerts, button, fill, field, settle, text } from '../test/dom'
import { mountApp, setupApp, where } from '../test/app'
import { admin, serverInfo, user } from '../test/fixtures'
import { apiError, json, mockApi, noContent } from '../test/fetch'

setupApp()

const forced = () => user({ must_change_password: true })

describe('the forced password change', () => {
  it('sends a user with must_change_password from any page to the change-password page', async () => {
    mockApi({
      'GET /api/v1/server-info': json(serverInfo()),
      'GET /api/v1/me': json(forced()),
    })
    await mountApp('/profile')
    expect(where()).toBe('/change-password')
    expect(text()).toContain('Choose a new password')
    expect(text()).toContain('temporary password')
    // The main navigation stays out of the way until the password is changed.
    expect(document.querySelector('nav[aria-label="Main"]')).toBeNull()
  })

  it('also sends them from the admin pages and from the start page', async () => {
    mockApi({
      'GET /api/v1/server-info': json(serverInfo()),
      'GET /api/v1/me': json(admin({ must_change_password: true })),
    })
    await mountApp('/admin/users')
    expect(where()).toBe('/change-password')
  })

  it('changes the password with the temporary one, then goes on to the profile', async () => {
    const api = mockApi({
      'GET /api/v1/server-info': json(serverInfo()),
      'GET /api/v1/me': json(forced()),
      'POST /api/v1/me/password': noContent(),
      'GET /api/v1/me/sessions': json([]),
    })
    await mountApp('/profile')
    await fill('Temporary password', 'temporary-password-1')
    await fill('New password', 'a brand new password')
    await fill('Confirm new password', 'a brand new password')
    await button('Change password').trigger('click')
    await settle()

    const posts = api.to('POST /api/v1/me/password')
    expect(posts).toHaveLength(1)
    expect(posts[0]!.body).toEqual({
      current_password: 'temporary-password-1',
      new_password: 'a brand new password',
    })
    expect(posts[0]!.headers['X-GTT-CSRF']).toBe('1')
    // The flag is clear now, so the guard lets the user in.
    expect(where()).toBe('/profile')
    expect(document.querySelector('nav[aria-label="Main"]')).not.toBeNull()
  })

  it('refuses a new password that is the current one before it asks the server', async () => {
    const api = mockApi({
      'GET /api/v1/server-info': json(serverInfo()),
      'GET /api/v1/me': json(forced()),
    })
    await mountApp('/profile')
    await fill('Temporary password', 'temporary-password-1')
    await fill('New password', 'temporary-password-1')
    await fill('Confirm new password', 'temporary-password-1')
    await button('Change password').trigger('click')
    await settle()
    expect(api.to('POST /api/v1/me/password')).toHaveLength(0)
    expect(field('New password').attributes('aria-invalid')).toBe('true')
    expect(alerts()).toEqual(['The new password must be different from the current one.'])
  })

  it('shows "this is not your current password" next to the field', async () => {
    mockApi({
      'GET /api/v1/server-info': json(serverInfo()),
      'GET /api/v1/me': json(forced()),
      'POST /api/v1/me/password': apiError('validation.failed', 422, {
        details: { current_password: 'validation.current_password_wrong' },
      }),
    })
    await mountApp('/profile')
    await fill('Temporary password', 'wrong-password-123')
    await fill('New password', 'a brand new password')
    await fill('Confirm new password', 'a brand new password')
    await button('Change password').trigger('click')
    await settle()
    expect(field('Temporary password').attributes('aria-invalid')).toBe('true')
    expect(alerts()).toEqual(['This is not your current password.'])
    expect(where()).toBe('/change-password')
  })

  it('checks the new password before it sends anything', async () => {
    const api = mockApi({
      'GET /api/v1/server-info': json(serverInfo()),
      'GET /api/v1/me': json(forced()),
    })
    await mountApp('/profile')
    await fill('Temporary password', 'temporary-password-1')
    await fill('New password', 'short')
    await fill('Confirm new password', 'short')
    await button('Change password').trigger('click')
    await settle()
    expect(alerts()).toEqual(['The password needs at least 12 characters.'])
    expect(api.to('POST /api/v1/me/password')).toHaveLength(0)
  })

  it('goes to the change-password page when any call answers 403 auth.password_change_required', async () => {
    // The user looks fine to the page (the flag was set after the page loaded), but the server says otherwise.
    mockApi({
      'GET /api/v1/server-info': json(serverInfo()),
      'GET /api/v1/me': json(admin()),
      'GET /api/v1/admin/users': apiError('auth.password_change_required', 403),
      'GET /api/v1/admin/roles': apiError('auth.password_change_required', 403),
    })
    await mountApp('/admin/users')
    await vi.waitFor(() => expect(where()).toBe('/change-password'))
    expect(text()).toContain('Choose a new password')
  })

  it('also works as a voluntary change from the profile, and signs out the other sessions', async () => {
    const api = mockApi({
      'GET /api/v1/server-info': json(serverInfo()),
      'GET /api/v1/me': json(user()),
      'GET /api/v1/me/sessions': json([]),
      'POST /api/v1/me/password': noContent(),
    })
    await mountApp('/profile')
    await fill('Current password', 'old password 123')
    await fill('New password', 'a brand new password')
    await fill('Confirm new password', 'a brand new password')
    await button('Change password').trigger('click')
    await settle()
    expect(api.to('POST /api/v1/me/password')).toHaveLength(1)
    expect(text()).toContain('Your password was changed. Your other sessions were signed out.')
    expect(where()).toBe('/profile')
    // The fields are empty again.
    expect((field('Current password').element as HTMLInputElement).value).toBe('')
  })
})
