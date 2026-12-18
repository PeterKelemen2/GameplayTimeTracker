import { describe, expect, it } from 'vitest'
import { apiError, json, mockApi } from '../test/fetch'
import { mountApp, setupApp } from '../test/app'
import { alerts, button, field, settle, text } from '../test/dom'
import {
  DEVICE_1,
  GAME_A,
  GAME_B,
  device,
  serverInfo,
  sessionItem,
  user,
  userGame,
} from '../test/fixtures'

setupApp()

const cursor = '2026-12-09T19:00:00Z'
const base = () => ({
  'GET /api/v1/server-info': json(serverInfo()),
  'GET /api/v1/me': json(user()),
  'GET /api/v1/user-games': json([userGame(), userGame({ id: GAME_B, display_name: 'Celeste' })]),
  'GET /api/v1/devices': json([device()]),
  'GET /api/v1/sessions': (call: { url: string }) =>
    json(
      call.url.includes(`user_game_id=${GAME_B}`)
        ? { sessions: [sessionItem({ id: 'b1', user_game_id: GAME_B })] }
        : call.url.includes('before=')
          ? { sessions: [sessionItem({ id: 'old', user_game_id: GAME_B, device_id: null })] }
          : { sessions: [sessionItem({ device_id: DEVICE_1 })], next_before: cursor },
    ),
})

describe('the sessions page', () => {
  it('lists sessions with game, local start, duration, source, visibility and device', async () => {
    const api = mockApi(base())
    await mountApp('/sessions')
    const cells = [...document.querySelectorAll('tbody tr td')].map((c) => c.textContent?.trim())
    expect(cells[0]).toBe('Hollow Knight')
    expect(cells[1]).toBe(
      new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' }).format(
        new Date('2026-12-10T19:00:00Z'),
      ),
    )
    expect(cells.slice(2)).toEqual(['1 h 30 m', 'Tracked', 'Public', 'Desk PC'])
    expect(api.to('GET /api/v1/sessions')[0]!.url).toBe('/api/v1/sessions')
    expect(api.calls.every((c) => c.method === 'GET')).toBe(true)
  })

  it('loads more with before, and shows a dash for a session without a device', async () => {
    const api = mockApi(base())
    await mountApp('/sessions')
    await button('Load more').trigger('click')
    await settle()
    expect(api.to('GET /api/v1/sessions')[1]!.url).toBe(
      `/api/v1/sessions?before=${encodeURIComponent(cursor)}`,
    )
    expect(document.querySelectorAll('tbody tr')).toHaveLength(2)
    expect(document.querySelectorAll('tbody tr')[1]!.lastElementChild!.textContent?.trim()).toBe(
      '—',
    )
  })

  it('filters by game and starts over', async () => {
    const api = mockApi(base())
    await mountApp('/sessions')
    await field('Game').setValue(GAME_B)
    await settle()
    expect(api.to('GET /api/v1/sessions').at(-1)!.url).toBe(
      `/api/v1/sessions?user_game_id=${GAME_B}`,
    )
    expect(document.querySelectorAll('tbody tr')).toHaveLength(1)
    expect(text()).toContain('Celeste')
  })

  it('explains the empty state', async () => {
    mockApi({ ...base(), 'GET /api/v1/sessions': json({ sessions: [] }) })
    await mountApp('/sessions')
    expect(text()).toContain('after a desktop app syncs')
    void GAME_A
  })

  it('shows an error by its code', async () => {
    mockApi({ ...base(), 'GET /api/v1/sessions': apiError('internal', 500) })
    await mountApp('/sessions')
    expect(alerts()).toContain('The server had an error. Try again later.')
  })
})
