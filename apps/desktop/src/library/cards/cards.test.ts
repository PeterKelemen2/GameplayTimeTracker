import { createRouter, memoryHistory } from '@gtt/ui/router'
import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { Component } from 'vue'
import { nextTick } from 'vue'
import { DEFAULT_HERO } from '../../assets/defaults/hero'
import { routes } from '../../routes'
import { resetStores, startStores } from '../../stores'
import { commands, emit, fail, ok, resetCore } from '../../test/core'
import { game, runningSession } from '../../test/fixtures'
import { CARDS } from '.'
import type { GameCardProps } from './useGameCard'

vi.mock('../../bindings', () => import('../../test/core'))
vi.mock('@tauri-apps/api/core', () => ({
  convertFileSrc: (path: string) => `asset://localhost/${path}`,
}))

const NOW = Date.parse('2026-12-15T12:00:00Z')
const DAY = 24 * 3600 * 1000
const relativeDays = (days: number) =>
  new Intl.RelativeTimeFormat(undefined, { numeric: 'auto' }).format(days, 'day')

type Wrapper = ReturnType<typeof mount>
let wrapper: Wrapper | undefined

beforeEach(async () => {
  resetCore()
  await startStores()
})
afterEach(() => {
  wrapper?.unmount()
  wrapper = undefined
  resetStores()
  vi.useRealTimers()
})

function mountCard(card: Component, props: Partial<GameCardProps> = {}): Wrapper {
  const router = createRouter({ routes, history: memoryHistory('/'), onError: (e) => void e })
  wrapper = mount(card, {
    props: { game: game({ id: 'g1', name: 'Hades' }), now: NOW, ...props },
    global: { plugins: [router] },
    attachTo: document.body,
  })
  return wrapper
}

const button = (w: Wrapper) => w.get('button')

describe.each(Object.entries(CARDS))('the %s card', (layout, card) => {
  it('shows the name, the playtime and when the game was last played', () => {
    const w = mountCard(card, {
      game: game({
        name: 'Hades',
        total_seconds: 12 * 3600 + 5 * 60,
        last_played_at: NOW - 3 * DAY,
      }),
    })
    const link = w.get('a.card__link')
    expect(link.text()).toContain('Hades')
    expect(link.text()).toContain('Playtime: 12 h 5 m')
    expect(link.text()).toContain(`Last played: ${relativeDays(-3)}`)
    expect(w.text()).not.toContain('Playing')
    expect(w.classes()).not.toContain('card--running')
  })

  it('says Never for a game that was not played yet', () => {
    const w = mountCard(card, { game: game({ total_seconds: 30, last_played_at: null }) })
    expect(w.get('a.card__link').text()).toContain('Playtime: < 1 m')
    expect(w.get('a.card__link').text()).toContain('Last played: Never')
  })

  it('links to the game page, and nothing nests a button in the link', () => {
    const w = mountCard(card, { game: game({ id: 'g7' }) })
    expect(w.get('a.card__link').attributes('href')).toBe('/games/g7')
    expect(w.get('a.card__link').find('button').exists()).toBe(false)
    // The link, then the Play button: the two tab stops of a card, in reading order.
    expect(w.findAll('a, button').map((e) => e.element.tagName)).toEqual(['A', 'BUTTON'])
  })

  it('shows the first letter of the name, hidden from screen readers, when there is no icon', () => {
    const w = mountCard(card, { game: game({ name: 'hades', icon_file: null }) })
    const tile = w.get('.card__tile')
    expect(tile.text()).toBe('H')
    expect(tile.attributes('aria-hidden')).toBe('true')
  })

  it('shows the stored icon through the asset protocol', () => {
    const w = mountCard(card, { game: game({ icon_file: '/images/g1/icon.0123abcd.png' }) })
    expect(w.get('.card__tile img').attributes('src')).toBe(
      'asset://localhost//images/g1/icon.0123abcd.png',
    )
  })

  it('shows Playing with the clock, and a border, while the game runs', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval', 'Date'] })
    vi.setSystemTime(NOW)
    commands.sessionsActive.mockResolvedValue(
      ok([runningSession({ game_id: 'g1', started_at: NOW - 65_000 })]),
    )
    resetStores()
    await startStores()
    const w = mountCard(card, { game: game({ id: 'g1', total_seconds: 3600 }) })
    expect(w.classes()).toContain('card--running')
    expect(w.get('a.card__link').text()).toContain('Playing')
    expect(w.get('a.card__link').text()).toContain('0:01:05')
    expect(w.get('a.card__link').text()).toContain('Last played: now')
    expect(w.get('a.card__link').text()).toContain('Playtime: 1 h 1 m')
    vi.advanceTimersByTime(1000)
    await nextTick()
    expect(w.get('a.card__link').text()).toContain('0:01:06')
  })

  it('does not show Playing for another game that runs', async () => {
    commands.sessionsActive.mockResolvedValue(ok([runningSession({ game_id: 'other' })]))
    resetStores()
    await startStores()
    const w = mountCard(card, { game: game({ id: 'g1' }) })
    expect(w.classes()).not.toContain('card--running')
    expect(w.text()).not.toContain('Playing')
  })

  describe('the Play button', () => {
    it('has the name of its game, and starts the default launch config through usePlay', async () => {
      commands.launcherLaunch.mockResolvedValue(ok('launched'))
      const w = mountCard(card, { game: game({ id: 'g1', name: 'Hades' }) })
      expect(button(w).attributes('aria-label')).toBe('Play Hades')
      expect(button(w).text()).toBe('Play')
      await button(w).trigger('click')
      await flushPromises()
      expect(commands.launcherLaunch).toHaveBeenCalledTimes(1)
      // Only the ids: the core finds the config and asks any confirmation (ADR 0018).
      expect(commands.launcherLaunch).toHaveBeenCalledWith('g1', null)
      expect(w.find('[role="alert"]').exists()).toBe(false)
    })

    it('is off while a launch waits for the core, so a second click starts nothing', async () => {
      let answer!: (value: unknown) => void
      commands.launcherLaunch.mockReturnValue(new Promise((resolve) => (answer = resolve)))
      const w = mountCard(card)
      await button(w).trigger('click')
      expect(button(w).attributes('disabled')).toBeDefined()
      await button(w).trigger('click')
      expect(commands.launcherLaunch).toHaveBeenCalledTimes(1)
      answer(ok('declined'))
      await flushPromises()
      expect(button(w).attributes('disabled')).toBeUndefined()
      expect(w.find('[role="alert"]').exists()).toBe(false) // A declined confirmation is no failure.
    })

    it('is off while the game runs', async () => {
      commands.sessionsActive.mockResolvedValue(ok([runningSession({ game_id: 'g1' })]))
      resetStores()
      await startStores()
      const w = mountCard(card, { game: game({ id: 'g1' }) })
      expect(button(w).attributes('disabled')).toBeDefined()
    })

    it('shows why a launch failed, tied to the button, and tries again on the next click', async () => {
      commands.launcherLaunch.mockResolvedValue(
        fail('launcher.no_launch_config', 'secret detail that the card does not repeat'),
      )
      const w = mountCard(card)
      await button(w).trigger('click')
      await flushPromises()
      const alert = w.get('[role="alert"]')
      expect(alert.text()).toContain('no launch config yet')
      expect(alert.text()).not.toContain('secret detail')
      expect(button(w).attributes('aria-describedby')).toBe(alert.attributes('id'))

      commands.launcherLaunch.mockResolvedValue(ok('launched'))
      await button(w).trigger('click')
      await flushPromises()
      expect(w.find('[role="alert"]').exists()).toBe(false)
      expect(button(w).attributes('aria-describedby')).toBeUndefined()
    })

    it('says that the program was not found when it moved', async () => {
      commands.launcherLaunch.mockResolvedValue(fail('launcher.target_missing', 'x'))
      const w = mountCard(card)
      await button(w).trigger('click')
      await flushPromises()
      expect(w.get('[role="alert"]').text()).toContain('program was not found')
    })
  })

  it('shows a game that starts while the card is open', async () => {
    const w = mountCard(card, { game: game({ id: 'g2', name: 'Celeste' }) })
    expect(w.classes()).not.toContain('card--running')
    emit('session-started', { session_id: 's9', game_id: 'g2', started_at: Date.now() })
    await nextTick()
    expect(w.classes()).toContain('card--running')
  })
})

describe.each([
  ['horizontal', CARDS.horizontal],
  ['vertical', CARDS.vertical],
])('the hero of the %s card', (_, card) => {
  it('shows the stored hero through the asset protocol, hidden from screen readers', () => {
    const w = mountCard(card, { game: game({ hero_file: '/images/g1/hero.0123abcd.png' }) })
    const hero = w.get('.card__hero')
    expect(hero.attributes('aria-hidden')).toBe('true')
    expect(hero.get('img').attributes('src')).toBe('asset://localhost//images/g1/hero.0123abcd.png')
    expect(hero.get('img').attributes('alt')).toBe('')
    expect(hero.get('img').attributes('loading')).toBe('lazy')
    // Not inside the link: the link's name stays the text of the game.
    expect(w.get('a.card__link').find('img[src*="hero"]').exists()).toBe(false)
  })

  it('shows the default hero, made of theme tokens, when the game has no hero', () => {
    const w = mountCard(card, { game: game({ hero_file: null }) })
    expect(w.find('.card__hero').exists()).toBe(true)
    expect(w.find('.card__hero img').exists()).toBe(false)
    expect(
      (w.get('.card__hero').element as HTMLElement).style.getPropertyValue('--hero-default'),
    ).toBe(DEFAULT_HERO)
  })

  it('falls back to the default hero when the image does not load, and tries a new file', async () => {
    const w = mountCard(card, { game: game({ hero_file: '/images/g1/hero.0123abcd.png' }) })
    await w.get('.card__hero img').trigger('error')
    expect(w.find('.card__hero img').exists()).toBe(false)
    await w.setProps({ game: game({ hero_file: '/images/g1/hero.89abcdef.png' }) })
    expect(w.get('.card__hero img').attributes('src')).toBe(
      'asset://localhost//images/g1/hero.89abcdef.png',
    )
  })
})

describe('the compact card', () => {
  it('has no hero: it is one dense line', () => {
    const w = mountCard(CARDS.compact, {
      game: game({ hero_file: '/images/g1/hero.0123abcd.png' }),
    })
    expect(w.find('.hero').exists()).toBe(false)
    expect(w.find('img[src*="hero"]').exists()).toBe(false)
  })
})

describe('a name that tries to be more than text', () => {
  it.each(Object.entries(CARDS))('is text on the %s card', (_, card) => {
    const name = '<img src=x onerror=alert(1)><b>Evil</b>'
    const w = mountCard(card, { game: game({ name }) })
    expect(w.get('.card__name').text()).toBe(name)
    expect(w.find('.card__name b').exists()).toBe(false)
    expect(button(w).attributes('aria-label')).toBe(`Play ${name}`)
  })
})
