// Reads and writes theme values by their token path (`colors.text`), so the editor needs no list of tokens of its own:
// it walks TOKENS (`@gtt/ui/theme`) and gets and sets each value through these two functions.
import type { Theme } from '@gtt/ui/theme'

/** What a token can hold. */
export type TokenValue = string | number | boolean

function split(path: string): [section: string, key: string] {
  const dot = path.indexOf('.')
  return [path.slice(0, dot), path.slice(dot + 1)]
}

/** The value of a token in a complete theme, or `undefined` for a path that is not in it. */
export function readToken(theme: Readonly<Theme>, path: string): TokenValue | undefined {
  const [section, key] = split(path)
  const values = (theme as unknown as Record<string, Record<string, unknown> | undefined>)[section]
  const value = values?.[key]
  return typeof value === 'string' || typeof value === 'number' || typeof value === 'boolean'
    ? value
    : undefined
}

/** A copy of `theme` with one value changed. The theme itself stays as it is. */
export function withToken(theme: Readonly<Theme>, path: string, value: TokenValue): Theme {
  const [section, key] = split(path)
  const copy = structuredClone(theme) as unknown as Record<string, Record<string, unknown>>
  const values = copy[section]
  if (values) values[key] = value
  return copy as unknown as Theme
}
