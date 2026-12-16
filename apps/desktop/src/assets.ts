// Game images in the webview (desktop.md § Assets). The core sends the absolute path of each stored image
// (`icon_file`, `hero_file`); the page turns it into an asset-protocol URL. The protocol is scoped to the images
// folder, and each file name carries a content hash, so a changed image always gets a new URL.
import { convertFileSrc } from '@tauri-apps/api/core'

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
