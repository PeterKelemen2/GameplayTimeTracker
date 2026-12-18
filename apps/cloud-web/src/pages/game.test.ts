import { describe, expect, it } from 'vitest'
import { apiError, json, mockApi } from '../test/fetch'
import { mountApp, setupApp } from '../test/app'
import { alerts, button, settle, text } from '../test/dom'
import {
  DEVICE_1,
  GAME_A,
  device,
  serverInfo,
  sessionItem,
  totals,
  user,
  userGame,
} from '../test/fixtures'

setupApp()

const page2 = '2026-12-09T19:00:00Z'
const base = () => ({
  'GET /api/v1/server-info': json(serverInfo()),
  'GET /api/v1/me': json(user()),
  [`GET /api/v1/user-games/${GAME_A}`]: json({ user_game: userGame(), totals: totals() }),
  'GET /api/v1/devices': json([device()]),
  'GET /api/v1/sessions': (call: { url: string }) =>
    json(
      call.url.includes('before=')
        ? { sessions: [sessionItem({ id: 'older', source: 'manual', visibility: 'private' })] }
        : { sessions: [sessionItem({ device_id: DEVICE_1 })], next_before: page2 },
    ),
})

describe('the game page', () => {
  it('shows the totals with the breakdown and the sessions', async () => {
    const api = mockApi(base())
    await mountApp(`/games/${GAME_A}`)
    expect(document.querySelector('h1')?.textContent).toBe('Hollow Knight')
    const page = text()
    expect(page).toContain('2 h 5 m')
    const facts = [...document.querySelectorAll('dl.facts > *')].map((e) => e.textContent?.trim())
    expect(facts).toEqual([
      'Tracked',
      '1 h 0 m',
      'Manual',
      '10 m',
      'Imported sessions',
      '30 m',
      'Imported offset',
      '25 m',
    ])
    expect(document.querySelectorAll('tbody tr')).toHaveLength(1)
    expect(api.to('GET /api/v1/sessions')[0]!.url).toBe(`/api/v1/sessions?user_game_id=${GAME_A}`)
    expect(page).toContain('Desk PC')
  })

  it('loads more sessions with the before cursor', async () => {
    const api = mockApi(base())
    await mountApp(`/games/${GAME_A}`)
    await button('Load more').trigger('click')
    await settle()
    const calls = api.to('GET /api/v1/sessions')
    expect(calls[1]!.url).toBe(
      `/api/v1/sessions?user_game_id=${GAME_A}&before=${encodeURIComponent(page2)}`,
    )
    expect(document.querySelectorAll('tbody tr')).toHaveLength(2)
    expect(text()).toContain('Manual')
    expect(text()).toContain('Private')
    expect(document.body.textContent).not.toContain('Load more')
  })

  it('shows the not-found page for an unknown game', async () => {
    mockApi({ ...base(), [`GET /api/v1/user-games/${GAME_A}`]: apiError('not_found', 404) })
    await mountApp(`/games/${GAME_A}`)
    expect(text()).toContain('Page not found')
  })

  it('shows another error by its code', async () => {
    mockApi({ ...base(), [`GET /api/v1/user-games/${GAME_A}`]: apiError('internal', 500) })
    await mountApp(`/games/${GAME_A}`)
    expect(alerts()).toContain('The server had an error. Try again later.')
  })
})
