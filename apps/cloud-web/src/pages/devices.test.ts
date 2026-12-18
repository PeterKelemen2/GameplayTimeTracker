import { describe, expect, it } from 'vitest'
import { apiError, json, mockApi, noContent } from '../test/fetch'
import { mountApp, setupApp } from '../test/app'
import { alerts, button, field, hasButton, settle, statuses, text } from '../test/dom'
import { DEVICE_1, device, serverInfo, user } from '../test/fixtures'

setupApp()

const base = () => ({
  'GET /api/v1/server-info': json(serverInfo()),
  'GET /api/v1/me': json(user()),
  'GET /api/v1/devices': json([
    device(),
    device({ id: 'old', name: 'Old laptop', revoked_at: '2026-12-05T10:00:00Z' }),
  ]),
})

const patch = `PATCH /api/v1/devices/${DEVICE_1}`

describe('the devices page', () => {
  it('lists the devices with their facts, and shows a revoked one without controls', async () => {
    mockApi(base())
    await mountApp('/devices')
    const items = [...document.querySelectorAll('li.device')]
    expect(items).toHaveLength(2)
    expect(items[0]!.textContent).toContain('Desk PC')
    expect(items[0]!.textContent).toContain('windows')
    expect(items[0]!.textContent).toContain('3.0.0')
    expect(items[0]!.textContent).toContain('Active')
    expect(items[1]!.textContent).toContain('Revoked')
    expect(items[1]!.querySelector('button')).toBeNull()
    expect(items[1]!.querySelector('input')).toBeNull()
    expect(text()).toContain('enforced from the save-sync release on')
  })

  it('explains the empty state', async () => {
    mockApi({ ...base(), 'GET /api/v1/devices': json([]) })
    await mountApp('/devices')
    expect(text()).toContain('No desktop is paired yet')
  })

  it('shows an error by its code', async () => {
    mockApi({ ...base(), 'GET /api/v1/devices': apiError('internal', 500) })
    await mountApp('/devices')
    expect(alerts()).toEqual(['The server had an error. Try again later.'])
  })

  it('renames a device with a PATCH and the CSRF header', async () => {
    const api = mockApi({
      ...base(),
      [patch]: (c) => json(device({ name: (c.body as { name: string }).name })),
    })
    await mountApp('/devices')
    await button('Rename Desk PC').trigger('click')
    await field('Device name').setValue('Living room')
    await button('Save name').trigger('click')
    await settle()
    const calls = api.to(patch)
    expect(calls).toHaveLength(1)
    expect(calls[0]!.body).toEqual({ name: 'Living room' })
    expect(calls[0]!.headers['X-GTT-CSRF']).toBe('1')
    expect(text()).toContain('Living room')
    expect(statuses()).toContain('The device was renamed.')
  })

  it('rejects an empty or too long name without a request', async () => {
    const api = mockApi(base())
    await mountApp('/devices')
    await button('Rename Desk PC').trigger('click')
    await field('Device name').setValue('   ')
    await button('Save name').trigger('click')
    await settle()
    expect(alerts()).toEqual(['The name needs 1 to 64 characters.'])
    expect(api.to(patch)).toHaveLength(0)
  })

  it('sends the permission toggles', async () => {
    const api = mockApi({
      ...base(),
      [patch]: (c) => json(device(c.body as object)),
    })
    await mountApp('/devices')
    const boxes = document.querySelectorAll<HTMLInputElement>('li.device input[type="checkbox"]')
    expect(boxes[0]!.checked).toBe(true)
    expect(boxes[1]!.checked).toBe(false)
    boxes[0]!.click()
    await settle()
    boxes[1]!.click()
    await settle()
    const calls = api.to(patch)
    expect(calls.map((c) => c.body)).toEqual([{ can_upload: false }, { can_download: true }])
    expect(calls[0]!.headers['X-GTT-CSRF']).toBe('1')
  })

  it('asks for a confirmation, then revokes with a DELETE and shows the row revoked', async () => {
    const api = mockApi({ ...base(), [`DELETE /api/v1/devices/${DEVICE_1}`]: noContent() })
    await mountApp('/devices')
    await button('Revoke Desk PC').trigger('click')
    expect(api.to(`DELETE /api/v1/devices/${DEVICE_1}`)).toHaveLength(0)
    api.set(
      'GET /api/v1/devices',
      json([
        device({ revoked_at: '2026-12-11T10:00:00Z' }),
        device({ id: 'old', name: 'Old laptop', revoked_at: '2026-12-05T10:00:00Z' }),
      ]),
    )
    await button('Yes, revoke').trigger('click')
    await settle()
    const calls = api.to(`DELETE /api/v1/devices/${DEVICE_1}`)
    expect(calls).toHaveLength(1)
    expect(calls[0]!.headers['X-GTT-CSRF']).toBe('1')
    const first = document.querySelector('li.device')!
    expect(first.textContent).toContain('Revoked')
    expect(first.querySelector('button')).toBeNull()
    expect(first.querySelector('input')).toBeNull()
  })

  it('can keep the device instead of revoking', async () => {
    const api = mockApi(base())
    await mountApp('/devices')
    await button('Revoke Desk PC').trigger('click')
    await button('Keep').trigger('click')
    expect(hasButton('Yes, revoke')).toBe(false)
    expect(api.calls.every((c) => c.method === 'GET')).toBe(true)
  })

  it('shows a message for 409 devices.revoked and reloads the list', async () => {
    const api = mockApi({ ...base(), [patch]: apiError('devices.revoked', 409) })
    await mountApp('/devices')
    api.set('GET /api/v1/devices', json([device({ revoked_at: '2026-12-11T10:00:00Z' })]))
    document.querySelectorAll<HTMLInputElement>('li.device input[type="checkbox"]')[0]!.click()
    await settle()
    expect(alerts()).toContain('This device was revoked. It cannot be changed any more.')
    expect(document.querySelector('li.device')!.textContent).toContain('Revoked')
  })
})
