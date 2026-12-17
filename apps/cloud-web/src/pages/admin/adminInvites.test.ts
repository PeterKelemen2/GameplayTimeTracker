import { describe, expect, it } from 'vitest'
import { alerts, button, field, settle, statuses, text } from '../../test/dom'
import { mountApp, setupApp } from '../../test/app'
import { admin, invite, roles, serverInfo } from '../../test/fixtures'
import { apiError, json, mockApi, noContent } from '../../test/fetch'

setupApp()

const TOKEN = 'inv_SECRET-0123456789abcdefghijklmnopqrstuvwxyzABCDEF'
const CREATED = {
  id: '99999999-9999-4999-8999-999999999999',
  token: TOKEN,
  path: `/invite?token=${TOKEN}`,
  expires_at: '2026-12-25T10:00:00Z',
}
const USED = invite({
  id: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',
  status: 'used',
  used_at: '2026-12-04T10:00:00Z',
  used_by: { id: 'u1', username: 'newbie' },
})

const base = () => ({
  'GET /api/v1/server-info': json(serverInfo()),
  'GET /api/v1/me': json(admin()),
  'GET /api/v1/admin/invites': json([invite(), USED]),
  'GET /api/v1/admin/roles': json(roles),
})

describe('the admin invites page', () => {
  it('lists the invites with their status, and never shows a token', async () => {
    mockApi(base())
    await mountApp('/admin/invites')
    const rows = [...document.querySelectorAll('.rows .row')].map((r) => r.textContent ?? '')
    expect(rows).toHaveLength(2)
    expect(rows[0]).toContain('Active')
    expect(rows[1]).toContain('Used')
    expect(rows[1]).toContain('newbie')
    // A used invite has no Revoke; an active one has.
    expect(document.querySelectorAll('button[aria-label^="Revoke the invite"]')).toHaveLength(1)
  })

  it('creates an invite and shows the full link once, built from the origin and the path', async () => {
    const api = mockApi({ ...base(), 'POST /api/v1/admin/invites': json(CREATED, 201) })
    await mountApp('/admin/invites')
    await field('Role').setValue('admin')
    await field('Valid for').setValue('24')
    await button('Create invite').trigger('click')
    await settle()

    const posts = api.to('POST /api/v1/admin/invites')
    expect(posts).toHaveLength(1)
    expect(posts[0]!.body).toEqual({ role: 'admin', expires_in_hours: 24 })
    expect(posts[0]!.headers['X-GTT-CSRF']).toBe('1')

    const link = field('Invite link').element as HTMLInputElement
    expect(link.value).toBe(`${window.location.origin}/invite?token=${TOKEN}`)
    expect(link.readOnly).toBe(true)
    expect(text()).toContain('This is the only time the link is shown.')
    expect(statuses()).toContain('The invite was created.')
  })

  it('copies the link, and tells the admin to copy it by hand when the browser cannot', async () => {
    const written: string[] = []
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: async (value: string) => void written.push(value) },
    })
    mockApi({ ...base(), 'POST /api/v1/admin/invites': json(CREATED, 201) })
    await mountApp('/admin/invites')
    await button('Create invite').trigger('click')
    await settle()
    await button('Copy link').trigger('click')
    await settle()
    expect(written).toEqual([`${window.location.origin}/invite?token=${TOKEN}`])
    expect(statuses()).toContain('The link was copied.')

    Object.defineProperty(navigator, 'clipboard', { configurable: true, value: undefined })
    await button('Copy link').trigger('click')
    await settle()
    expect(statuses().join(' ')).toContain('press Ctrl+C to copy it')
    Reflect.deleteProperty(navigator, 'clipboard')
  })

  it('shows the link only once: Done removes it, and the list and a reload never have it', async () => {
    const api = mockApi({ ...base(), 'POST /api/v1/admin/invites': json(CREATED, 201) })
    const { wrapper } = await mountApp('/admin/invites')
    await button('Create invite').trigger('click')
    await settle()
    expect(document.body.innerHTML).toContain(TOKEN)

    await button('Done').trigger('click')
    await settle()
    expect(document.body.innerHTML).not.toContain(TOKEN)
    expect(document.querySelector('#invite-link-title')).toBeNull()

    // A second create replaces the first link, so only one link ever shows.
    await button('Create invite').trigger('click')
    await settle()
    expect(document.querySelectorAll('#invite-link-title')).toHaveLength(1)
    wrapper.unmount()

    // Opening the page again (a reload): the token is nowhere, because the list answers without tokens.
    const second = await mountApp('/admin/invites')
    expect(document.body.innerHTML).not.toContain(TOKEN)
    expect(JSON.stringify(api.to('GET /api/v1/admin/invites').map((c) => c.url))).not.toContain(
      TOKEN,
    )
    second.wrapper.unmount()
  })

  it('moves the focus to the list heading when the link is closed', async () => {
    mockApi({ ...base(), 'POST /api/v1/admin/invites': json(CREATED, 201) })
    await mountApp('/admin/invites')
    await button('Create invite').trigger('click')
    await settle()
    await button('Done').trigger('click')
    await settle()
    expect(document.activeElement?.id).toBe('invites-title')
  })

  it('shows a refused lifetime next to its field', async () => {
    mockApi({
      ...base(),
      'POST /api/v1/admin/invites': apiError('validation.failed', 422, {
        details: { expires_in_hours: 'validation.out_of_range' },
      }),
    })
    await mountApp('/admin/invites')
    await button('Create invite').trigger('click')
    await settle()
    expect(field('Valid for').attributes('aria-invalid')).toBe('true')
    expect(alerts()).toEqual(['The lifetime must be 1 hour to 30 days.'])
  })

  it('revokes an unused invite and reloads the list', async () => {
    const first = invite()
    const api = mockApi({
      ...base(),
      [`DELETE /api/v1/admin/invites/${first.id}`]: noContent(),
    })
    await mountApp('/admin/invites')
    api.set('GET /api/v1/admin/invites', json([USED]))
    await button(/^Revoke the invite created/).trigger('click')
    await settle()
    const deletes = api.to(`DELETE /api/v1/admin/invites/${first.id}`)
    expect(deletes).toHaveLength(1)
    expect(deletes[0]!.headers['X-GTT-CSRF']).toBe('1')
    expect(document.querySelectorAll('.rows .row')).toHaveLength(1)
    expect(statuses()).toContain('The invite was revoked.')
  })
})
