import { DOMWrapper } from '@vue/test-utils'
import { describe, expect, it } from 'vitest'
import { button, settle, statuses, text } from '../../test/dom'
import { mountApp, setupApp, where } from '../../test/app'
import { admin, serverInfo, user } from '../../test/fixtures'
import { json, mockApi } from '../../test/fetch'

setupApp()

const radio = (mode: string) =>
  new DOMWrapper(document.querySelector<HTMLInputElement>(`input[value="${mode}"]`)!)

describe('the admin settings page', () => {
  it('shows the registration mode and saves a new one', async () => {
    const api = mockApi({
      'GET /api/v1/server-info': json(serverInfo()),
      'GET /api/v1/me': json(admin()),
      'GET /api/v1/admin/settings/registration': json({ mode: 'closed' }),
      'PUT /api/v1/admin/settings/registration': (call) => json(call.body),
    })
    await mountApp('/admin/settings')
    // Each radio is named by its label's text, which holds the mode and what it means.
    expect(radio('closed').element.labels?.[0]?.textContent).toContain(
      'Only admins create accounts.',
    )
    expect(radio('closed').element.checked).toBe(true)
    // Nothing to save while the mode is unchanged.
    expect(button('Save').attributes('disabled')).toBeDefined()

    await radio('invite').setValue(true)
    await button('Save').trigger('click')
    await settle()
    const puts = api.to('PUT /api/v1/admin/settings/registration')
    expect(puts).toHaveLength(1)
    expect(puts[0]!.body).toEqual({ mode: 'invite' })
    expect(puts[0]!.headers['X-GTT-CSRF']).toBe('1')
    expect(statuses()).toContain('The registration mode was saved.')
  })

  it('needs server.settings: a user who has only users.manage goes to the profile', async () => {
    mockApi({
      'GET /api/v1/server-info': json(serverInfo()),
      'GET /api/v1/me': json(user({ permissions: ['users.manage'] })),
      'GET /api/v1/me/sessions': json([]),
    })
    await mountApp('/admin/settings')
    expect(where()).toBe('/profile')
  })

  it('has no Settings link for a user without server.settings', async () => {
    mockApi({
      'GET /api/v1/server-info': json(serverInfo()),
      'GET /api/v1/me': json(user({ permissions: ['users.manage'] })),
      'GET /api/v1/admin/users': json([]),
      'GET /api/v1/admin/roles': json([]),
    })
    await mountApp('/admin/users')
    expect(document.querySelector('nav[aria-label="Admin"]')!.textContent).not.toContain('Settings')
    expect(text()).toContain('Invites')
  })
})
