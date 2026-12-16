// The contrast pairs of frontend.md § Accessibility baseline, as data (ADR 0017). The tests check every built-in
// theme against them, and the theme editor warns when a custom theme fails one.

import { parseHexColor, relativeLuminance, type Rgba } from './color.ts'
import type { Theme, TokenPath } from './parse.ts'

/** A foreground token drawn on a background token, and the WCAG contrast ratio it needs. */
export interface ContrastPair {
  foreground: TokenPath
  background: TokenPath
  /** 4.5 for text (WCAG AA at any size), 3 for marks that are not text (focus rings, progress bars). */
  minimum: number
}

/** One row of the frontend.md table: every foreground on every background. */
interface ContrastRule {
  foregrounds: readonly TokenPath[]
  backgrounds: readonly TokenPath[]
  minimum: number
}

const SURFACES = [
  'colors.background',
  'colors.surface',
  'colors.cardStart',
  'colors.cardEnd',
] as const satisfies readonly TokenPath[]

/** frontend.md § Accessibility baseline, row by row. A new token drawn on another token adds its pairs here. */
const RULES: readonly ContrastRule[] = [
  {
    foregrounds: ['colors.text', 'colors.textMuted', 'colors.running'],
    backgrounds: SURFACES,
    minimum: 4.5,
  },
  // `button` is also the link color.
  {
    foregrounds: ['colors.button'],
    backgrounds: ['colors.background', 'colors.surface'],
    minimum: 4.5,
  },
  {
    foregrounds: ['colors.buttonText'],
    backgrounds: ['colors.button', 'colors.buttonPositive', 'colors.buttonNegative'],
    minimum: 4.5,
  },
  { foregrounds: ['colors.footerText'], backgrounds: ['colors.footer'], minimum: 4.5 },
  {
    foregrounds: ['colors.focusRing', 'colors.progressStart', 'colors.progressEnd'],
    backgrounds: SURFACES,
    minimum: 3,
  },
]

/** Every pair a theme should meet. */
export const CONTRAST_PAIRS: readonly ContrastPair[] = Object.freeze(
  RULES.flatMap(({ foregrounds, backgrounds, minimum }) =>
    foregrounds.flatMap((foreground) =>
      backgrounds.map((background) => Object.freeze({ foreground, background, minimum })),
    ),
  ),
)

/** WCAG 2 contrast ratio of two colors, from 1 to 21. Alpha is ignored; see `contrastOf` for translucent colors. */
export function contrastRatio(a: Rgba, b: Rgba): number {
  const la = relativeLuminance(a)
  const lb = relativeLuminance(b)
  return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05)
}

/** A translucent foreground as it shows on an opaque background. */
function composite(fg: Rgba, bg: Rgba): Rgba {
  const a = fg.a / 255
  const mix = (f: number, b: number) => Math.round(f * a + b * (1 - a))
  return { r: mix(fg.r, bg.r), g: mix(fg.g, bg.g), b: mix(fg.b, bg.b), a: 255 }
}

function colorAt(theme: Readonly<Theme>, path: TokenPath): Rgba | null {
  const dot = path.indexOf('.')
  const section = (theme as unknown as Record<string, Record<string, unknown> | undefined>)[
    path.slice(0, dot)
  ]
  return parseHexColor(section?.[path.slice(dot + 1)])
}

export interface ContrastResult extends ContrastPair {
  /** The ratio, rounded down to two decimals, as WCAG checkers show it. */
  ratio: number
  passes: boolean
}

/**
 * Checks every pair of a theme. A translucent foreground is laid over its background first; the background's own
 * alpha is ignored. A pair whose color is missing or invalid counts as failing with ratio 1.
 */
export function checkContrast(theme: Readonly<Theme>): ContrastResult[] {
  return CONTRAST_PAIRS.map((pair) => {
    const fg = colorAt(theme, pair.foreground)
    const bg = colorAt(theme, pair.background)
    const exact = fg === null || bg === null ? 1 : contrastRatio(composite(fg, bg), bg)
    const ratio = Math.floor(exact * 100) / 100
    return { ...pair, ratio, passes: exact >= pair.minimum }
  })
}
