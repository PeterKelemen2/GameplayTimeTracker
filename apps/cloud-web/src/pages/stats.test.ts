import { describe, expect, it } from 'vitest'
import { localDay } from '../format'
import { apiError, json, mockApi } from '../test/fetch'
import { mountApp, setupApp } from '../test/app'
import { alerts, button, settle, text } from '../test/dom'
import { GAME_A, GAME_B, serverInfo, totals, user, userGame } from '../test/fixtures'

setupApp()

const dayList = (from: string, to: string) => {
  const out = []
  const [y, m, d] = from.split('-').map(Number)
  for (let i = 0; ; i++) {
    const date = localDay(new Date(y!, m! - 1, d! + i))
    out.push({
      date,
      games:
        i === 0
          ? [
              { user_game_id: GAME_A, seconds: 5400 },
              { user_game_id: GAME_B, seconds: 600 },
            ]
          : [],
    })
    if (date === to) return out
  }
}

const base = () => ({
  'GET /api/v1/server-info': json(serverInfo()),
  'GET /api/v1/me': json(user()),
  'GET /api/v1/user-games': json([userGame(), userGame({ id: GAME_B, display_name: 'Celeste' })]),
  'GET /api/v1/stats/games': json([
    { user_game_id: GAME_B, totals: totals({ total_seconds: 600 }) },
    { user_game_id: GAME_A, totals: totals({ total_seconds: 5400 }) },
  ]),
  'GET /api/v1/stats/daily': (call: { url: string }) => {
    const q = new URL(call.url, 'http://x').searchParams
    return json({ days: dayList(q.get('from')!, q.get('to')!) })
  },
})

const tz = Intl.DateTimeFormat().resolvedOptions().timeZone
const daysAgo = (n: number) => {
  const now = new Date()
  return localDay(new Date(now.getFullYear(), now.getMonth(), now.getDate() - n))
}

describe('the stats page', () => {
  it('asks for 30 days in the browser time zone with local dates', async () => {
    const api = mockApi(base())
    await mountApp('/stats')
    const q = new URL(api.to('GET /api/v1/stats/daily')[0]!.url, 'http://x').searchParams
    expect(q.get('tz')).toBe(tz)
    expect(q.get('from')).toBe(daysAgo(29))
    expect(q.get('to')).toBe(daysAgo(0))
    expect(api.calls.every((c) => c.method === 'GET')).toBe(true)
  })

  it('changes the range with the buttons', async () => {
    const api = mockApi(base())
    await mountApp('/stats')
    await button('7 days').trigger('click')
    await settle()
    let q = new URL(api.to('GET /api/v1/stats/daily').at(-1)!.url, 'http://x').searchParams
    expect(q.get('from')).toBe(daysAgo(6))
    await button('90 days').trigger('click')
    await settle()
    q = new URL(api.to('GET /api/v1/stats/daily').at(-1)!.url, 'http://x').searchParams
    expect(q.get('from')).toBe(daysAgo(89))
    expect(button('90 days').attributes('aria-pressed')).toBe('true')
  })

  it('draws stacked bars and a text alternative', async () => {
    mockApi(base())
    await mountApp('/stats')
    const svg = document.querySelector('svg.chart')!
    expect(svg.getAttribute('role')).toBe('img')
    expect(svg.getAttribute('aria-labelledby')).toBeTruthy()
    // One day has two games: two stacked rects.
    expect(svg.querySelectorAll('rect.bar')).toHaveLength(2)
    expect(svg.querySelectorAll('title')).toHaveLength(30)
    expect(document.querySelector('figcaption')?.textContent).toContain('1 h 40 m')
    const rows = document.querySelectorAll('figure table tbody tr')
    expect(rows).toHaveLength(30)
    expect(rows[0]!.textContent).toContain('Hollow Knight 1 h 30 m')
    expect(rows[0]!.textContent).toContain('Celeste 10 m')
    expect(document.querySelectorAll('.legend li')).toHaveLength(2)
  })

  it('lists the totals per game, most played first', async () => {
    mockApi(base())
    await mountApp('/stats')
    const rows = [...document.querySelectorAll('.rows .row')].map((r) => r.textContent ?? '')
    expect(rows[0]).toContain('Hollow Knight')
    expect(rows[0]).toContain('1 h 30 m')
    expect(rows[1]).toContain('Celeste')
  })

  it('shows an error by its code, for an unknown time zone too', async () => {
    mockApi({
      ...base(),
      'GET /api/v1/stats/daily': apiError('validation.failed', 422, {
        details: { tz: 'validation.time_zone_unknown' },
      }),
    })
    await mountApp('/stats')
    expect(alerts()).toEqual(['Some fields are not valid.'])
    expect(text()).not.toContain('Playtime per day')
  })
})
