import { describe, expect, it } from 'vitest'
import darkDocument from './builtin/dark.json'
import lightDocument from './builtin/light.json'
import { colorSchemeOf, DARK_THEME, LIGHT_THEME, parseTheme, validateTokenValue } from './parse.ts'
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
    textMuted: '#B0B8D9',
    progressStart: '#89ACF2',
    progressEnd: '#B7BDF8',
    running: '#C3E88D',
    button: '#3BC9E3',
    buttonPositive: '#90EE90',
    buttonNegative: '#ED0C0C',
    footer: '#2C6893',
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

describe('built-in themes', () => {
  it('Dark is exactly the token defaults (ADR 0017)', () => {
    const fromTokens: Record<string, Record<string, unknown>> = {}
    for (const t of tokens) {
      const [section, key] = t.path.split('.') as [string, string]
      ;(fromTokens[section] ??= {})[key] = t.default
    }
    expect(darkDocument).toEqual({ version: 1, ...fromTokens })
    expect(DARK_THEME).toEqual(darkDocument)
  })

  it.each([
    ['dark.json', darkDocument, 'dark'],
    ['light.json', lightDocument, 'light'],
  ])('%s is complete and valid, with the expected color scheme', (_, document, scheme) => {
    const { theme, issues } = parseTheme(document)
    expect(issues).toEqual([])
    expect(theme).toEqual(document)
    expect(colorSchemeOf(theme)).toBe(scheme)
  })

  it('Light has the ADR 0017 colors, and Dark shape, effects and motion except a lighter shadow', () => {
    expect(LIGHT_THEME.colors).toEqual({
      background: '#F3F5FA',
      surface: '#FFFFFF',
      border: '#C9CFE0',
      focusRing: '#3D5FD0',
      text: '#1E2030',
      textMuted: '#555C7C',
      cardStart: '#FFFFFF',
      cardEnd: '#E4E8F4',
      running: '#23692A',
      progressStart: '#3F5FC4',
      progressEnd: '#5B66C9',
      button: '#0E7490',
      buttonPositive: '#2E7D32',
      buttonNegative: '#C62828',
      buttonText: '#FFFFFF',
      footer: '#2F5F8A',
      footerText: '#FFFFFF',
      shadow: '#1E2030',
    })
    expect(LIGHT_THEME.shape).toEqual(DARK_THEME.shape)
    expect(LIGHT_THEME.motion).toEqual(DARK_THEME.motion)
    expect(LIGHT_THEME.effects).toEqual({ ...DARK_THEME.effects, shadowStrength: 0.15 })
  })

  it('are frozen', () => {
    expect(Object.isFrozen(LIGHT_THEME)).toBe(true)
    expect(Object.isFrozen(LIGHT_THEME.colors)).toBe(true)
    expect(Object.isFrozen(DARK_THEME.effects)).toBe(true)
  })
})
