import { afterEach, describe, expect, it, vi } from 'vitest'
import { assetUrl, heroBackground, initialOf } from './assets'
import { DEFAULT_HERO } from './assets/defaults/hero'

const convertFileSrc = vi.hoisted(() =>
  vi.fn<(path: string) => string>((path) => `asset://localhost/${encodeURIComponent(path)}`),
)
vi.mock('@tauri-apps/api/core', () => ({ convertFileSrc }))

afterEach(() => {
  convertFileSrc.mockClear()
})

describe('assetUrl', () => {
  it('turns a stored image path into an asset-protocol URL', () => {
    const file = '/data/GameplayTimeTracker/images/g1/icon.0123abcd.png'
    expect(assetUrl(file)).toBe(`asset://localhost/${encodeURIComponent(file)}`)
    expect(convertFileSrc).toHaveBeenCalledWith(file)
  })

  it('gives no URL for a game without an image', () => {
    expect(assetUrl(null)).toBeNull()
    expect(assetUrl(undefined)).toBeNull()
    expect(assetUrl('')).toBeNull()
    expect(convertFileSrc).not.toHaveBeenCalled()
  })

  it('gives no URL, so the fallback shows, when the URL cannot be built', () => {
    vi.spyOn(console, 'warn').mockImplementation(() => {})
    convertFileSrc.mockImplementationOnce(() => {
      throw new TypeError('no Tauri')
    })
    expect(assetUrl('/x/icon.0123abcd.png')).toBeNull()
  })
})

describe('initialOf', () => {
  it.each([
    ['hades', 'H'],
    ['  zelda ', 'Z'],
    ['élan', 'É'],
    ['😀 Party', '😀'],
    ['', '?'],
    ['   ', '?'],
  ])('%j gives %j', (name, initial) => {
    expect(initialOf(name)).toBe(initial)
  })
})

describe('heroBackground', () => {
  it('layers the stored hero, covering its box, over the default hero', () => {
    const file = '/images/g1/hero.0123abcd.png'
    expect(heroBackground(file)).toBe(
      `url("asset://localhost/${encodeURIComponent(file)}") center / cover no-repeat, ${DEFAULT_HERO}`,
    )
  })

  it('is the default hero alone for a game without a hero, or when no URL can be built', () => {
    expect(heroBackground(null)).toBe(DEFAULT_HERO)
    expect(heroBackground(undefined)).toBe(DEFAULT_HERO)
    expect(heroBackground('')).toBe(DEFAULT_HERO)
    vi.spyOn(console, 'warn').mockImplementation(() => {})
    convertFileSrc.mockImplementationOnce(() => {
      throw new TypeError('no Tauri')
    })
    expect(heroBackground('/x/hero.0123abcd.png')).toBe(DEFAULT_HERO)
  })

  it('is made of theme tokens, with no literal color, so each theme gets its own default', () => {
    expect(DEFAULT_HERO).toBe('var(--card-background)')
  })

  it('escapes a URL so that nothing in it can end the CSS string', () => {
    convertFileSrc.mockReturnValueOnce('asset://x/a"); background: red; ("b\\c')
    expect(heroBackground('/x/hero.0123abcd.png')).toBe(
      `url("asset://x/a\\"); background: red; (\\"b\\\\c") center / cover no-repeat, ${DEFAULT_HERO}`,
    )
  })

  it.each([['line\nbreak'], ['nul\0byte'], ['tab\there'], ['delete\x7f']])(
    'refuses a URL with a control character (%j) and shows the default',
    (url) => {
      convertFileSrc.mockReturnValueOnce(`asset://x/${url}`)
      expect(heroBackground('/x/hero.0123abcd.png')).toBe(DEFAULT_HERO)
    },
  )
})
