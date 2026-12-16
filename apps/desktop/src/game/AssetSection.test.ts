import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import { commands, emit, fail, ok, resetCore } from '../test/core'
import { alerts, button, hasButton, link, text } from '../test/dom'
import { detail } from '../test/fixtures'

vi.mock('../bindings', () => import('../test/core'))
vi.mock('@tauri-apps/api/core', () => ({
  convertFileSrc: (path: string) => `asset://localhost/${path}`,
}))

const ICON = '/images/g1/icon.0123abcd.png'
const HERO = '/images/g1/hero.89abcdef.png'
const NEW_HERO = '/images/g1/hero.76543210.png'

let app: Awaited<ReturnType<typeof mountApp>>
beforeEach(() => {
  resetCore()
  commands.gamesGet.mockResolvedValue(ok(detail({ name: 'Hades' })))
})
afterEach(() => {
  app?.wrapper.unmount()
  resetStores()
})

async function open(game = detail({ name: 'Hades' }), key = false): Promise<void> {
  commands.gamesGet.mockResolvedValue(ok(game))
  commands.secretsSgdbKeyStatus.mockResolvedValue(
    ok({ set: key, storage: key ? ('keyring' as const) : null }),
  )
  app = await mountApp('/games/g1')
}

const section = (): HTMLElement => {
  const found = document.querySelector<HTMLElement>('[aria-labelledby="assets-title"]')
  if (!found) throw new Error('no images section')
  return found
}
const hero = (): HTMLElement => section().querySelector<HTMLElement>('.hero')!
const heroStyle = (): string => hero().style.getPropertyValue('--hero')

/** Opens the Refresh menu and clicks the item. */
async function refreshWith(item: string | RegExp): Promise<void> {
  await button('Refresh images').trigger('click')
  await button(item).trigger('click')
  await flushPromises()
}

describe('the hero and the icon', () => {
  it('shows the stored hero over the default, with a name for screen readers', async () => {
    await open(detail({ icon_file: ICON, hero_file: HERO }))
    expect(heroStyle()).toBe(
      `url("asset://localhost/${HERO}") center / cover no-repeat, var(--card-background)`,
    )
    expect(hero().getAttribute('role')).toBe('img')
    expect(hero().getAttribute('aria-label')).toBe('Hero image of Hades')
    expect(section().querySelector('img')?.getAttribute('src')).toBe(`asset://localhost/${ICON}`)
  })

  it('shows the default hero, made from theme tokens, and the initial of a game with no images', async () => {
    await open(detail({ name: 'hades' }))
    expect(heroStyle()).toBe('var(--card-background)')
    expect(hero().getAttribute('aria-label')).toBe('Default hero image')
    expect(section().querySelector('img')).toBeNull()
    expect(section().textContent).toContain('This game has none, so the default shows.')
    expect(section().querySelector('.game-icon__initial')?.textContent).toBe('H')
  })

  it('has no literal color, radius or shadow in its styles', async () => {
    const files = import.meta.glob(
      ['./AssetSection.vue', './AssetMenu.vue', './SgdbMatchSection.vue'],
      {
        query: '?raw',
        import: 'default',
        eager: true,
      },
    )
    for (const [file, source] of Object.entries(files)) {
      const styles = (source as string).split('<style')[1] ?? ''
      expect(`${file}: ${styles}`).not.toMatch(/#[0-9a-f]{3,8}\b|rgba?\(|hsla?\(/i)
      expect(`${file}: ${styles}`).not.toMatch(/box-shadow:[ \t]*(?![ \t])(?!var\(|none)/)
      expect(`${file}: ${styles}`).not.toMatch(/border-radius:[ \t]*(?![ \t])(?!var\(|0)/)
    }
  })
})

describe('refreshing', () => {
  it('makes the icon from the program', async () => {
    await open()
    commands.assetsRefresh.mockResolvedValue(ok({ icon_updated: true, hero_updated: false }))
    await refreshWith('Icon from the program')
    expect(commands.assetsRefresh).toHaveBeenCalledWith('g1', 'icon_from_exe')
    expect(text(section())).toContain('Updated the icon.')
    expect(alerts()).toEqual([])
  })

  it('makes the hero image from the icon, which needs an icon', async () => {
    await open()
    await button('Refresh images').trigger('click')
    const item = button('Hero image from the icon (needs an icon)')
    expect(item.attributes('disabled')).toBeDefined()
    await item.trigger('click')
    expect(commands.assetsRefresh).not.toHaveBeenCalled()
    app.wrapper.unmount()
    resetStores()

    commands.assetsRefresh.mockResolvedValue(ok({ icon_updated: false, hero_updated: true }))
    await open(detail({ icon_file: ICON }))
    await refreshWith('Hero image from the icon')
    expect(commands.assetsRefresh).toHaveBeenCalledWith('g1', 'hero_from_icon')
    expect(text(section())).toContain('Updated the hero image.')
  })

  it('offers SteamGridDB only when an API key is saved', async () => {
    await open(detail(), false)
    expect(commands.secretsSgdbKeyStatus).toHaveBeenCalled()
    await button('Refresh images').trigger('click')
    expect(hasButton(/SteamGridDB/)).toBe(false)
    expect(text(section())).toContain(
      'To download images from SteamGridDB, save an API key in Settings.',
    )
    expect(link('Settings').attributes('href')).toBe('/settings')
    app.wrapper.unmount()
    resetStores()

    commands.assetsRefresh.mockResolvedValue(ok({ icon_updated: true, hero_updated: true }))
    await open(detail(), true)
    expect(text(section())).not.toContain('save an API key')
    await refreshWith('Icon and hero image from SteamGridDB')
    expect(commands.assetsRefresh).toHaveBeenCalledWith('g1', 'sgdb_full')
    expect(text(section())).toContain('Updated the icon and the hero image.')
  })

  it('says when nothing changed', async () => {
    await open()
    commands.assetsRefresh.mockResolvedValue(ok({ icon_updated: false, hero_updated: false }))
    await refreshWith('Icon from the program')
    expect(text(section())).toContain('Nothing changed.')
  })

  it('loads the game again after a change', async () => {
    await open()
    commands.assetsRefresh.mockResolvedValue(ok({ icon_updated: true, hero_updated: false }))
    commands.gamesGet.mockClear()
    commands.gamesGet.mockResolvedValue(ok(detail({ icon_file: ICON })))
    await refreshWith('Icon from the program')
    expect(commands.gamesGet).toHaveBeenCalledWith('g1')
    expect(section().querySelector('img')?.getAttribute('src')).toBe(`asset://localhost/${ICON}`)
  })

  it('shows the core message when the program has no icon', async () => {
    await open()
    commands.assetsRefresh.mockResolvedValue(
      fail('assets.no_image', 'The game has no executable or icon to take an icon from'),
    )
    await refreshWith('Icon from the program')
    expect(alerts()).toEqual(['The game has no executable or icon to take an icon from'])
  })

  it.each([
    ['sgdb.no_key', 'Save your SteamGridDB API key in Settings first.'],
    ['sgdb.unauthorized', 'SteamGridDB did not accept the API key. Check it in Settings.'],
    ['sgdb.not_found', 'SteamGridDB has no images for this game.'],
    ['sgdb.rate_limited', 'SteamGridDB asks you to slow down. Try again in a minute.'],
    ['sgdb.network', 'GTT could not connect to SteamGridDB. Check your connection and try again.'],
    ['game.not_found', 'This game no longer exists. It may have been deleted.'],
  ])('tells the user what to do for %s', async (code, message) => {
    await open(detail(), true)
    commands.assetsRefresh.mockResolvedValue(fail(code, 'raw text'))
    await refreshWith('Icon and hero image from SteamGridDB')
    expect(alerts()).toEqual([message])
  })

  it('adds a lead-in to an error it has no text for', async () => {
    await open()
    commands.assetsRefresh.mockResolvedValue(fail('internal.database', 'Database error'))
    await refreshWith('Icon from the program')
    expect(alerts()).toEqual(['The icon could not be updated. Database error'])
  })

  it('disables every control while it works, and says what it does', async () => {
    await open(detail({ icon_file: ICON, hero_file: HERO }))
    let finish!: (value: unknown) => void
    commands.assetsRefresh.mockReturnValue(new Promise((resolve) => (finish = resolve)))
    await refreshWith('Icon from the program')
    expect(text(section())).toContain('Reading the icon…')
    for (const name of [
      'Choose icon…',
      'Remove icon',
      'Choose hero image…',
      'Remove hero image',
      'Refresh images',
    ]) {
      expect(button(name).attributes('disabled')).toBeDefined()
    }
    finish(ok({ icon_updated: true, hero_updated: false }))
    await flushPromises()
    expect(button('Refresh images').attributes('disabled')).toBeUndefined()
    expect(text(section())).not.toContain('Reading the icon…')
  })

  it('clears an old message when the next action starts', async () => {
    await open()
    commands.assetsRefresh.mockResolvedValue(fail('assets.no_image', 'No icon in the program'))
    await refreshWith('Icon from the program')
    expect(alerts()).toEqual(['No icon in the program'])
    commands.assetsRefresh.mockResolvedValue(ok({ icon_updated: true, hero_updated: false }))
    await refreshWith('Icon from the program')
    expect(alerts()).toEqual([])
  })
})

describe('custom images and removal', () => {
  it.each([
    ['Choose icon…', 'icon', 'Changed the icon.'],
    ['Choose hero image…', 'hero', 'Changed the hero image.'],
  ])('%s opens the native picker for the %s and sends no path', async (name, kind, notice) => {
    await open()
    commands.assetsSetCustomViaPicker.mockResolvedValue(ok(detail({ hero_file: HERO })))
    await button(name).trigger('click')
    await flushPromises()
    expect(commands.assetsSetCustomViaPicker).toHaveBeenCalledTimes(1)
    expect(commands.assetsSetCustomViaPicker).toHaveBeenCalledWith('g1', kind)
    expect(text(section())).toContain(notice)
  })

  it('changes nothing when the user closes the picker', async () => {
    await open()
    commands.assetsSetCustomViaPicker.mockResolvedValue(ok(null))
    commands.gamesGet.mockClear()
    await button('Choose icon…').trigger('click')
    await flushPromises()
    expect(commands.gamesGet).not.toHaveBeenCalled()
    expect(alerts()).toEqual([])
    expect(section().querySelector('.notice')).toBeNull()
  })

  it('shows why a picked file cannot be used', async () => {
    await open()
    commands.assetsSetCustomViaPicker.mockResolvedValue(
      fail('assets.invalid_image', 'The image cannot be used: it is damaged or incomplete'),
    )
    await button('Choose hero image…').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual(['The image cannot be used: it is damaged or incomplete'])
  })

  it.each([
    ['Remove icon', 'icon', 'Removed the icon.'],
    ['Remove hero image', 'hero', 'Removed the hero image.'],
  ])('%s clears the %s', async (name, kind, notice) => {
    await open(detail({ icon_file: ICON, hero_file: HERO }))
    commands.assetsClear.mockResolvedValue(ok(detail()))
    await button(name).trigger('click')
    await flushPromises()
    expect(commands.assetsClear).toHaveBeenCalledWith('g1', kind)
    expect(text(section())).toContain(notice)
  })

  it('has nothing to remove for a game without images', async () => {
    await open()
    expect(button('Remove icon').attributes('disabled')).toBeDefined()
    expect(button('Remove hero image').attributes('disabled')).toBeDefined()
    await button('Remove icon').trigger('click')
    expect(commands.assetsClear).not.toHaveBeenCalled()
  })

  it('shows a failed removal', async () => {
    await open(detail({ icon_file: ICON }))
    commands.assetsClear.mockResolvedValue(fail('internal.database', 'Database error'))
    await button('Remove icon').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual(['The icon could not be removed. Database error'])
  })
})

describe('assets-changed', () => {
  it('shows a new hero when the core says the game changed', async () => {
    await open(detail({ hero_file: HERO }))
    expect(heroStyle()).toContain(HERO)
    commands.gamesGet.mockResolvedValue(ok(detail({ hero_file: NEW_HERO })))
    emit('assets-changed', { game_id: 'g1' })
    await flushPromises()
    expect(heroStyle()).toContain(NEW_HERO)
    expect(heroStyle()).not.toContain(HERO)
  })

  it('ignores the images of another game', async () => {
    await open(detail({ hero_file: HERO }))
    commands.gamesGet.mockClear()
    emit('assets-changed', { game_id: 'g2' })
    await flushPromises()
    expect(commands.gamesGet).not.toHaveBeenCalled()
  })

  it('falls back to the default hero when the images are removed elsewhere', async () => {
    await open(detail({ icon_file: ICON, hero_file: HERO }))
    commands.gamesGet.mockResolvedValue(ok(detail()))
    emit('assets-changed', { game_id: 'g1' })
    await flushPromises()
    expect(heroStyle()).toBe('var(--card-background)')
    expect(section().querySelector('img')).toBeNull()
  })
})
