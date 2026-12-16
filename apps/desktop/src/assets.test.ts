import { afterEach, describe, expect, it, vi } from 'vitest'
import { assetUrl, initialOf } from './assets'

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
