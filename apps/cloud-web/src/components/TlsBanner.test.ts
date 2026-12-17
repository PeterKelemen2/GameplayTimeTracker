import { describe, expect, it } from 'vitest'
import { mountApp, setupApp } from '../test/app'
import { alerts, statuses } from '../test/dom'
import { apiError, json, mockApi } from '../test/fetch'
import { admin, serverInfo } from '../test/fixtures'

setupApp()

const BANNER = 'This connection is not encrypted. Passwords and tokens are sent in plain text.'

describe('the plain-HTTP banner', () => {
  it('shows on every page while the connection is not encrypted, and has no way to dismiss it', async () => {
    mockApi({
      'GET /api/v1/server-info': json(serverInfo({ tls: false })),
      'GET /api/v1/me': apiError('auth.unauthenticated', 401),
    })
    const { router } = await mountApp('/login')
    expect(statuses()).toContain(BANNER)
    const banner = document.querySelector('.tls-banner')!
    expect(banner.getAttribute('role')).toBe('status')
    expect(banner.querySelector('button, a, [tabindex]')).toBeNull()

    await router.push('register')
    expect(statuses()).toContain(BANNER)
    expect(document.querySelectorAll('.tls-banner')).toHaveLength(1)
  })

  it('shows on the admin pages too', async () => {
    mockApi({
      'GET /api/v1/server-info': json(serverInfo({ tls: false })),
      'GET /api/v1/me': json(admin()),
      'GET /api/v1/admin/users': json([]),
      'GET /api/v1/admin/roles': json([]),
    })
    await mountApp('/admin/users')
    expect(statuses()).toContain(BANNER)
  })

  it('is not there over TLS', async () => {
    mockApi({
      'GET /api/v1/server-info': json(serverInfo({ tls: true })),
      'GET /api/v1/me': apiError('auth.unauthenticated', 401),
    })
    await mountApp('/login')
    expect(document.querySelector('.tls-banner')).toBeNull()
  })

  it('says so when the server cannot be reached, with a way to try again', async () => {
    const api = mockApi({})
    api.set('GET /api/v1/server-info', () => {
      throw new TypeError('Failed to fetch')
    })
    api.set('GET /api/v1/me', () => {
      throw new TypeError('Failed to fetch')
    })
    await mountApp('/login')
    expect(alerts()).toContain('Cannot reach the server. Try again')
  })
})
