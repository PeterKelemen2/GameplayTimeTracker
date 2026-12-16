// Turns a theme into CSS custom properties (frontend.md § Theming, § Security rules).
//
// Every value is built from validated numbers and booleans: colors are parsed into channels and formatted again,
// numbers are formatted from numbers. Only names from TOKENS and DERIVED_TOKENS are ever written, always through
// `style.setProperty`, so the engine works under a CSP without 'unsafe-inline'. Besides the custom properties, the
// engine sets one standard property, `color-scheme`, to `light` or `dark` from the theme's background (ADR 0017), so
// scrollbars, selects and other native controls match the theme.

import { formatHexColor, parseHexColor, type Rgba } from './color.ts'
import { colorSchemeOf, parseTheme, type Theme, type TokenPath } from './parse.ts'
import { DERIVED_TOKENS, TOKENS, type TokenSpec } from './tokens.ts'

export interface ThemeCssOptions {
  /** The user setting `ui.reduced_motion`. */
  reducedMotion?: boolean
  /** Whether the OS reports `prefers-reduced-motion: reduce`. `applyTheme` fills this in itself. */
  prefersReducedMotion?: boolean
}

export type ApplyThemeOptions = Omit<ThemeCssOptions, 'prefersReducedMotion'>

export type CssVarEntry = readonly [name: `--${string}`, value: string]

/** Every custom property the engine may write, in write order. */
export const THEME_CSS_VARS: readonly `--${string}`[] = [
  ...TOKENS.flatMap((t): `--${string}`[] => (t.cssVar === null ? [] : [t.cssVar])),
  ...DERIVED_TOKENS.map((d) => d.cssVar),
]

const KNOWN_CSS_VARS: ReadonlySet<string> = new Set(THEME_CSS_VARS)

export const REDUCED_MOTION_QUERY = '(prefers-reduced-motion: reduce)'

/** Backdrop blur radius when `effects.blur` is on. */
const BLUR_RADIUS_PX = 12

/** At most 4 decimals, never exponent notation for values in token ranges, `-0` printed as `0`. */
function formatNumber(n: number): string {
  const rounded = Math.round(n * 10_000) / 10_000
  return Object.is(rounded, -0) ? '0' : String(rounded)
}

function getValue(theme: Theme, token: TokenSpec): unknown {
  const dot = token.path.indexOf('.')
  const section = (theme as unknown as Record<string, Record<string, unknown>>)[
    token.path.slice(0, dot)
  ]
  return section?.[token.path.slice(dot + 1)]
}

const TOKEN_BY_PATH = new Map<string, TokenSpec>(TOKENS.map((t) => [t.path, t]))

/** Reads a token value from a theme that `parseTheme` has already normalised. */
function read(theme: Theme, path: TokenPath): unknown {
  const token = TOKEN_BY_PATH.get(path)
  return token === undefined ? undefined : getValue(theme, token)
}

const BLACK: Rgba = { r: 0, g: 0, b: 0, a: 255 }

function color(theme: Theme, path: TokenPath): Rgba {
  return parseHexColor(read(theme, path)) ?? BLACK
}

function num(theme: Theme, path: TokenPath): number {
  const value = read(theme, path)
  return typeof value === 'number' ? value : 0
}

function bool(theme: Theme, path: TokenPath): boolean {
  return read(theme, path) === true
}

function shadow(c: Rgba, alpha: number, geometry: string): string {
  if (alpha <= 0) return 'none'
  return `${geometry} rgba(${c.r}, ${c.g}, ${c.b}, ${formatNumber(Math.min(1, alpha))})`
}

function gradient(theme: Theme, from: TokenPath, to: TokenPath, angle: string): string {
  const start = formatHexColor(color(theme, from))
  if (!bool(theme, 'effects.gradients')) return start
  return `linear-gradient(${angle}, ${start}, ${formatHexColor(color(theme, to))})`
}

function derivedValues(theme: Theme, options: ThemeCssOptions): Record<string, string> {
  const shadowColor = color(theme, 'colors.shadow')
  // The color's own alpha times the strength, so a translucent shadow color stays translucent.
  const alpha = bool(theme, 'effects.shadows')
    ? (shadowColor.a / 255) * num(theme, 'effects.shadowStrength')
    : 0
  const reduced =
    !bool(theme, 'motion.enabled') ||
    options.reducedMotion === true ||
    options.prefersReducedMotion === true
  return {
    '--shadow-card': shadow(shadowColor, alpha, '0 2px 8px'),
    '--shadow-raised': shadow(shadowColor, alpha * 1.5, '0 8px 24px'),
    '--card-background': gradient(theme, 'colors.cardStart', 'colors.cardEnd', 'to right'),
    '--card-background-vertical': gradient(
      theme,
      'colors.cardStart',
      'colors.cardEnd',
      'to bottom',
    ),
    '--progress-background': gradient(
      theme,
      'colors.progressStart',
      'colors.progressEnd',
      'to right',
    ),
    '--backdrop-blur': bool(theme, 'effects.blur') ? `blur(${BLUR_RADIUS_PX}px)` : 'none',
    '--motion-scale': reduced ? '0' : formatNumber(num(theme, 'motion.durationScale')),
  }
}

function tokenValue(token: TokenSpec, value: unknown): string {
  switch (token.kind) {
    case 'color':
      return formatHexColor(parseHexColor(value) ?? BLACK)
    case 'px':
      return `${formatNumber(typeof value === 'number' ? value : token.default)}px`
    case 'number':
      return formatNumber(typeof value === 'number' ? value : token.default)
    case 'boolean':
      return value === true ? '1' : '0'
  }
}

function cssVarsOfNormalised(theme: Theme, options: ThemeCssOptions): CssVarEntry[] {
  const entries: CssVarEntry[] = []
  for (const token of TOKENS as readonly TokenSpec[]) {
    if (token.cssVar !== null)
      entries.push([token.cssVar, tokenValue(token, getValue(theme, token))])
  }
  const derived = derivedValues(theme, options)
  for (const { cssVar } of DERIVED_TOKENS) entries.push([cssVar, derived[cssVar] ?? 'none'])
  return entries
}

/**
 * Pure: the custom properties for a theme, in THEME_CSS_VARS order. The theme is normalised again first, so a
 * value that slipped past the type system (for example from IPC) takes its default instead of reaching CSS.
 */
export function themeToCssVars(theme: Theme, options: ThemeCssOptions = {}): CssVarEntry[] {
  return cssVarsOfNormalised(parseTheme(theme).theme, options)
}

interface LiveTheme {
  dispose: () => void
}

const live = new WeakMap<HTMLElement, LiveTheme>()

function writeEntries(target: HTMLElement, entries: readonly CssVarEntry[]): void {
  for (const [name, value] of entries) {
    if (KNOWN_CSS_VARS.has(name)) target.style.setProperty(name, value)
  }
}

/**
 * Writes the theme's custom properties onto `target` and follows `prefers-reduced-motion` live. Calling it again
 * for the same target replaces the earlier theme and listener. Returns a disposer that stops the listener (the
 * properties stay; use `clearTheme` to remove them).
 */
export function applyTheme(
  theme: Theme,
  options: ApplyThemeOptions = {},
  target: HTMLElement = document.documentElement,
): () => void {
  live.get(target)?.dispose()

  const normalised = parseTheme(theme).theme
  const view = target.ownerDocument.defaultView
  const query =
    view !== null && typeof view.matchMedia === 'function'
      ? view.matchMedia(REDUCED_MOTION_QUERY)
      : null
  const write = () => {
    writeEntries(
      target,
      cssVarsOfNormalised(normalised, {
        reducedMotion: options.reducedMotion,
        prefersReducedMotion: query?.matches === true,
      }),
    )
  }
  write()
  // Always one of two keywords, never text from the theme.
  target.style.setProperty('color-scheme', colorSchemeOf(normalised))
  query?.addEventListener('change', write)

  let disposed = false
  const handle: LiveTheme = {
    dispose: () => {
      if (disposed) return
      disposed = true
      query?.removeEventListener('change', write)
      if (live.get(target) === handle) live.delete(target)
    },
  }
  live.set(target, handle)
  return handle.dispose
}

/** Stops the live listener for `target` and removes every property the engine writes. Others stay. */
export function clearTheme(target: HTMLElement = document.documentElement): void {
  live.get(target)?.dispose()
  for (const name of THEME_CSS_VARS) target.style.removeProperty(name)
  target.style.removeProperty('color-scheme')
}
