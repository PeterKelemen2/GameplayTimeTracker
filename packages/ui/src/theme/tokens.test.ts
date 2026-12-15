import { describe, expect, it } from 'vitest'
import { validateTokenValue } from './parse.ts'
import { DERIVED_TOKENS, TOKEN_GROUPS, TOKENS, type TokenSpec } from './tokens.ts'

const tokens: readonly TokenSpec[] = TOKENS
const byPath = new Map(tokens.map((t) => [t.path, t]))

// desktop.md § Themes, the sample document (the built-in Dark theme).
const DARK_SAMPLE = {
  colors: {
    background: '#1E2030',
    cardStart: '#414769',
    cardEnd: '#2E324A',
    text: '#DAE4FF',
    textMuted: '#9AA3C7',
    progressStart: '#89ACF2',
    progressEnd: '#B7BDF8',
    running: '#C3E88D',
    button: '#3BC9E3',
    buttonPositive: '#90EE90',
    buttonNegative: '#ED0C0C',
    footer: '#3377A6',
    footerText: '#DAE4FF',
    shadow: '#151515',
  },
  shape: { radiusSmall: 4, radiusMedium: 8, radiusLarge: 14 },
  effects: { shadows: true, shadowStrength: 0.35, gradients: true, blur: false },
  motion: { enabled: true, durationScale: 1.0 },
}

// legacy-import.md § Theme colors: every v2 color maps onto one of these tokens.
const V2_TARGETS = [
  'background',
  'cardStart',
  'cardEnd',
  'progressStart',
  'progressEnd',
  'text',
  'running',
  'footer',
  'footerText',
  'button',
  'buttonPositive',
  'buttonNegative',
  'shadow',
]

describe('token list', () => {
  it('has every value of the desktop.md sample, with the Dark values as defaults', () => {
    for (const [section, values] of Object.entries(DARK_SAMPLE)) {
      for (const [key, value] of Object.entries(values)) {
        const path = `${section}.${key}`
        expect([path, byPath.get(path)?.default]).toEqual([path, value])
      }
    }
  })

  it('has a token for every v2 color', () => {
    const missing = V2_TARGETS.filter((key) => !byPath.has(`colors.${key}`))
    expect(missing).toEqual([])
  })

  it('has the surface, radius, effects and motion tokens frontend.md names', () => {
    expect(byPath.get('colors.surface')?.cssVar).toBe('--color-surface')
    expect(byPath.get('colors.background')?.cssVar).toBe('--color-background')
    expect(byPath.get('shape.radiusSmall')?.cssVar).toBe('--radius-sm')
    expect(byPath.get('shape.radiusMedium')?.cssVar).toBe('--radius-md')
    expect(byPath.get('shape.radiusLarge')?.cssVar).toBe('--radius-lg')
    const wanted = [
      'effects.shadows',
      'effects.shadowStrength',
      'effects.gradients',
      'effects.blur',
      'motion.enabled',
      'motion.durationScale',
    ]
    expect(wanted.filter((path) => !byPath.has(path))).toEqual([])
    const derived = DERIVED_TOKENS.map((d) => d.cssVar)
    expect(derived).toContain('--shadow-card')
    expect(derived).toContain('--motion-scale')
  })

  it('has unique, well-formed paths and CSS names', () => {
    const paths = tokens.map((t) => t.path)
    expect(new Set(paths).size).toBe(paths.length)
    for (const path of paths) expect(path).toMatch(/^[a-z]+\.[a-zA-Z]+$/)

    const names = [
      ...tokens.flatMap((t) => (t.cssVar === null ? [] : [t.cssVar])),
      ...DERIVED_TOKENS.map((d) => d.cssVar),
    ]
    expect(new Set(names).size).toBe(names.length)
    for (const name of names) expect(name).toMatch(/^--[a-z]+(?:-[a-z]+)*$/)
  })

  it('maps colors to --color-<kebab-key>', () => {
    for (const t of tokens) {
      if (t.kind !== 'color' || t.cssVar === null) continue
      const kebab = t.path.slice('colors.'.length).replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`)
      expect(t.cssVar).toBe(`--color-${kebab}`)
    }
  })

  it('gives every token a valid default, a label, a known group and sane ranges', () => {
    const groups: readonly string[] = TOKEN_GROUPS
    const bad = tokens.filter(
      (t) =>
        validateTokenValue(t, t.default) !== t.default ||
        t.label.length === 0 ||
        !groups.includes(t.group) ||
        ((t.kind === 'px' || t.kind === 'number') && !(t.min < t.max && t.step > 0)) ||
        (t.kind === 'boolean' && t.cssVar !== null),
    )
    expect(bad.map((t) => t.path)).toEqual([])
  })

  it('derives only from known tokens', () => {
    for (const d of DERIVED_TOKENS) {
      expect(d.from.filter((path) => !byPath.has(path))).toEqual([])
    }
  })

  it('is plain data that survives a JSON round trip', () => {
    expect(JSON.parse(JSON.stringify(TOKENS))).toEqual(TOKENS)
    expect(JSON.parse(JSON.stringify(DERIVED_TOKENS))).toEqual(DERIVED_TOKENS)
  })
})
