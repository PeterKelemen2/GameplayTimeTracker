// Hex color parsing. The engine turns every color into numbers and formats it again, so no character of an input
// string ever reaches a CSS value.

/** `#RGB`, `#RRGGBB` or `#RRGGBBAA`, nothing else. `$` in a JS regex without the `m` flag is the true end. */
const HEX_COLOR = /^#(?:[0-9a-fA-F]{3}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})$/

export interface Rgba {
  /** 0–255 */
  r: number
  g: number
  b: number
  /** 0–255 */
  a: number
}

export function isHexColor(value: unknown): value is string {
  return typeof value === 'string' && HEX_COLOR.test(value)
}

/** Parses a theme color into channels, or returns `null` for anything that is not one of the three forms. */
export function parseHexColor(value: unknown): Rgba | null {
  if (!isHexColor(value)) return null
  let hex = value.slice(1)
  if (hex.length === 3) hex = [...hex].map((c) => c + c).join('')
  const channel = (i: number) => Number.parseInt(hex.slice(i, i + 2), 16)
  return { r: channel(0), g: channel(2), b: channel(4), a: hex.length === 8 ? channel(6) : 255 }
}

function byte(n: number): string {
  return n.toString(16).padStart(2, '0')
}

/** Canonical CSS form: lowercase `#rrggbb`, or `#rrggbbaa` when not opaque. */
export function formatHexColor({ r, g, b, a }: Rgba): string {
  return `#${byte(r)}${byte(g)}${byte(b)}${a === 255 ? '' : byte(a)}`
}

/** One sRGB channel (0–255) in linear light, as WCAG 2 defines it. */
function linear(channel: number): number {
  const c = channel / 255
  return c <= 0.040_45 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4
}

/** WCAG 2 relative luminance, 0 (black) to 1 (white). The alpha channel is ignored. */
export function relativeLuminance({ r, g, b }: Rgba): number {
  return 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

export type ColorScheme = 'light' | 'dark'

/**
 * Above this relative luminance, black text has more contrast on a color than white text, so a background above it
 * is light (ADR 0017). The core uses the same threshold (`crates/desktop-core/src/themes`).
 */
export const LIGHT_LUMINANCE_THRESHOLD = 0.179

/** `light` for a background whose luminance is above the threshold; `dark` for any other, or for a non-color. */
export function colorSchemeOfBackground(background: unknown): ColorScheme {
  const rgba = parseHexColor(background)
  return rgba !== null && relativeLuminance(rgba) > LIGHT_LUMINANCE_THRESHOLD ? 'light' : 'dark'
}
