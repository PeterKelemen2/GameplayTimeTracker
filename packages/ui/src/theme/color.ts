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
