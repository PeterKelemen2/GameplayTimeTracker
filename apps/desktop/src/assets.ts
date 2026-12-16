// Game images in the webview (desktop.md § Assets). The core sends the absolute path of each stored image
// (`icon_file`, `hero_file`); the page turns it into an asset-protocol URL. The protocol is scoped to the images
// folder, and each file name carries a content hash, so a changed image always gets a new URL.
import { convertFileSrc } from '@tauri-apps/api/core'
import { DEFAULT_HERO } from './assets/defaults/hero'

/** The asset-protocol URL of a stored image, or `null` when there is none or the URL cannot be built. */
export function assetUrl(file: string | null | undefined): string | null {
  if (!file) return null
  try {
    return convertFileSrc(file)
  } catch (error) {
    // Outside Tauri (tests, a plain browser) there is no asset protocol: show the fallback.
    console.warn('Cannot build an image URL', error)
    return null
  }
}

/**
 * The first character of a name, upper-case, for the tile shown when a game has no icon. `Array.from` keeps a
 * character outside the basic plane whole.
 */
export function initialOf(name: string): string {
  return Array.from(name.trim())[0]?.toUpperCase() ?? '?'
}

/**
 * The value of the CSS `background` shorthand for a game's hero: the stored image, centred and covering its box, over
 * the default hero ([`DEFAULT_HERO`]). The default is the last layer, so it also shows when the image does not load.
 * A game without a hero gets the default alone. A card sets it with `style.setProperty` or `:style`, which the CSP
 * allows, and the image is covered by `img-src` (the asset protocol).
 */
export function heroBackground(file: string | null | undefined): string {
  const url = assetUrl(file)
  const quoted = url === null ? null : quoteCssUrl(url)
  return quoted === null ? DEFAULT_HERO : `url(${quoted}) center / cover no-repeat, ${DEFAULT_HERO}`
}

/**
 * `url` as a double-quoted CSS string, or `null` for one that has a control character. `convertFileSrc` already
 * percent-encodes the path, so the escapes are a second line of defence: nothing in a path can end the string.
 */
function quoteCssUrl(url: string): string | null {
  let quoted = '"'
  for (const char of url) {
    const code = char.codePointAt(0) ?? 0
    if (code < 0x20 || code === 0x7f) return null
    quoted += char === '"' || char === '\\' ? `\\${char}` : char
  }
  return `${quoted}"`
}
