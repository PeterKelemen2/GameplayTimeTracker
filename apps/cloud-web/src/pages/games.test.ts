import { describe, expect, it } from 'vitest'
import { apiError, json, mockApi } from '../test/fetch'
import { mountApp, setupApp, where } from '../test/app'
import { alerts, link, text } from '../test/dom'
import {
  DEVICE_1,
  GAME_A,
  GAME_B,
  device,
  serverInfo,
  sessionItem,
  totals,
  user,
  userGame,
} from '../test/fixtures'

setupApp()

const base = () => ({
  'GET /api/v1/server-info': json(serverInfo()),
  'GET /api/v1/me': json(user()),
  'GET /api/v1/user-games': json([
    userGame(),
    userGame({
      id: GAME_B,
      display_name: 'Celeste',
      game_id: null,
      sgdb_id: null,
      verified: false,
    }),
  ]),
  'GET /api/v1/stats/games': json([
    { user_game_id: GAME_A, totals: totals() },
    { user_game_id: GAME_B, totals: totals({ total_seconds: 90, last_played: null }) },
  ]),
  'GET /api/v1/devices': json([device()]),
})

describe('the games page', () => {
  it('lists the games with total, last played and the identified badge, and writes nothing', async () => {
    const api = mockApi(base())
    await mountApp('/games')
    const rows = [...document.querySelectorAll('.rows .row')].map((r) => r.textContent ?? '')
    expect(rows).toHaveLength(2)
    expect(rows[0]).toContain('Hollow Knight')
    expect(rows[0]).toContain('2 h 5 m played')
    expect(rows[0]).toContain('Last played')
    expect(rows[0]).toContain('Identified')
    expect(rows[0]).not.toContain('Not identified')
    expect(rows[1]).toContain('Celeste')
    expect(rows[1]).toContain('Not identified')
    expect(api.calls.every((c) => c.method === 'GET')).toBe(true)
    expect(api.unhandled).toEqual([])
  })

  it('sends the browser time zone for the totals', async () => {
    const api = mockApi(base())
    await mountApp('/games')
    const tz = Intl.DateTimeFormat().resolvedOptions().timeZone
    expect(api.to('GET /api/v1/stats/games')[0]!.url).toBe(
      `/api/v1/stats/games?tz=${encodeURIComponent(tz)}`,
    )
  })

  it('links to the game page', async () => {
    mockApi({
      ...base(),
      [`GET /api/v1/user-games/${GAME_A}`]: json({ user_game: userGame(), totals: totals() }),
      'GET /api/v1/sessions': json({ sessions: [] }),
    })
    await mountApp('/games')
    link('Hollow Knight').element.click()
    await import('../test/dom').then((m) => m.settle())
    expect(where()).toBe(`/games/${GAME_A}`)
  })

  it('explains the empty state', async () => {
    mockApi({ ...base(), 'GET /api/v1/user-games': json([]), 'GET /api/v1/stats/games': json([]) })
    await mountApp('/games')
    expect(text()).toContain('after a desktop app syncs')
  })

  it('shows an error by its code', async () => {
    mockApi({ ...base(), 'GET /api/v1/user-games': apiError('internal', 500) })
    await mountApp('/games')
    expect(alerts()).toEqual(['The server had an error. Try again later.'])
  })

  it('has the new header links, and / goes to the games', async () => {
    mockApi(base())
    await mountApp('/')
    expect(where()).toBe('/games')
    const nav = [...document.querySelectorAll('nav[aria-label="Main"] a')].map((a) => a.textContent)
    expect(nav).toEqual(['Games', 'Sessions', 'Stats', 'Devices', 'Profile'])
    void DEVICE_1
    void sessionItem
  })
})
