import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { reactive } from 'vue'
import {
  applyTheme,
  clearTheme,
  REDUCED_MOTION_QUERY,
  THEME_CSS_VARS,
  themeToCssVars,
} from './css.ts'
import { DEFAULT_THEME, LIGHT_THEME, parseTheme, type Theme } from './parse.ts'
import { DERIVED_TOKENS, TOKENS } from './tokens.ts'

function theme(edit: (t: Theme) => void = () => {}): Theme {
  const t = parseTheme(DEFAULT_THEME).theme
  edit(t)
  return t
}

function vars(t: Theme, options = {}): Record<string, string> {
  return Object.fromEntries(themeToCssVars(t, options))
}

function styleNames(el: HTMLElement): string[] {
  return Array.from({ length: el.style.length }, (_, i) => el.style.item(i)).toSorted()
}

const SHADOW_VARS = DERIVED_TOKENS.map((d) => d.cssVar).filter((n) => n.startsWith('--shadow-'))

describe('themeToCssVars', () => {
  it('maps the default theme', () => {
    expect(themeToCssVars(DEFAULT_THEME)).toEqual([
      ['--color-background', '#1e2030'],
      ['--color-surface', '#272a3f'],
      ['--color-border', '#3a3f5c'],
      ['--color-focus-ring', '#89acf2'],
      ['--color-text', '#dae4ff'],
      ['--color-text-muted', '#b0b8d9'],
      ['--color-card-start', '#414769'],
      ['--color-card-end', '#2e324a'],
      ['--color-running', '#c3e88d'],
      ['--color-progress-start', '#89acf2'],
      ['--color-progress-end', '#b7bdf8'],
      ['--color-button', '#3bc9e3'],
      ['--color-button-positive', '#90ee90'],
      ['--color-button-negative', '#ed0c0c'],
      ['--color-button-text', '#000000'],
      ['--color-footer', '#2c6893'],
      ['--color-footer-text', '#dae4ff'],
      ['--radius-sm', '4px'],
      ['--radius-md', '8px'],
      ['--radius-lg', '14px'],
      ['--shadow-card', '0 2px 8px rgba(21, 21, 21, 0.35)'],
      ['--shadow-raised', '0 8px 24px rgba(21, 21, 21, 0.525)'],
      ['--card-background', 'linear-gradient(to right, #414769, #2e324a)'],
      ['--card-background-vertical', 'linear-gradient(to bottom, #414769, #2e324a)'],
      ['--progress-background', 'linear-gradient(to right, #89acf2, #b7bdf8)'],
      ['--backdrop-blur', 'none'],
      ['--motion-scale', '1'],
    ])
  })

  it('emits every token and derived name exactly once, in THEME_CSS_VARS order', () => {
    const names = themeToCssVars(DEFAULT_THEME).map(([n]) => n)
    expect(names).toEqual(THEME_CSS_VARS)
    for (const name of TOKENS.flatMap((t) => (t.cssVar === null ? [] : [t.cssVar]))) {
      expect(names).toContain(name)
    }
    for (const d of DERIVED_TOKENS) expect(names).toContain(d.cssVar)
  })

  it('writes colors in canonical form, keeping alpha', () => {
    const v = vars(
      theme((t) => {
        t.colors.background = '#FFF'
        t.colors.surface = '#11223380'
      }),
    )
    expect(v['--color-background']).toBe('#ffffff')
    expect(v['--color-surface']).toBe('#11223380')
  })

  it('turns every shadow token to none when shadows are off', () => {
    const v = vars(theme((t) => (t.effects.shadows = false)))
    expect(SHADOW_VARS.length).toBeGreaterThanOrEqual(2)
    expect(SHADOW_VARS.map((name) => [name, v[name]])).toEqual(SHADOW_VARS.map((n) => [n, 'none']))
  })

  it('turns shadows off at strength 0 and scales a translucent shadow color', () => {
    const off = vars(theme((t) => (t.effects.shadowStrength = 0)))
    expect(SHADOW_VARS.map((name) => [name, off[name]])).toEqual(
      SHADOW_VARS.map((n) => [n, 'none']),
    )

    const v = vars(
      theme((t) => {
        t.colors.shadow = '#00000080'
        t.effects.shadowStrength = 1
      }),
    )
    expect(v['--shadow-card']).toBe('0 2px 8px rgba(0, 0, 0, 0.502)')
    expect(v['--shadow-raised']).toBe('0 8px 24px rgba(0, 0, 0, 0.7529)')

    const full = vars(theme((t) => (t.effects.shadowStrength = 1)))
    expect(full['--shadow-raised']).toBe('0 8px 24px rgba(21, 21, 21, 1)')
  })

  it('uses the flat start colors when gradients are off', () => {
    const v = vars(theme((t) => (t.effects.gradients = false)))
    expect(v['--card-background']).toBe('#414769')
    expect(v['--card-background-vertical']).toBe('#414769')
    expect(v['--progress-background']).toBe('#89acf2')
  })

  it('switches the backdrop blur', () => {
    expect(vars(theme((t) => (t.effects.blur = true)))['--backdrop-blur']).toBe('blur(12px)')
  })

  it('computes --motion-scale', () => {
    expect(vars(theme((t) => (t.motion.durationScale = 1.5)))['--motion-scale']).toBe('1.5')
    expect(vars(theme((t) => (t.motion.enabled = false)))['--motion-scale']).toBe('0')
    expect(vars(DEFAULT_THEME, { reducedMotion: true })['--motion-scale']).toBe('0')
    expect(vars(DEFAULT_THEME, { prefersReducedMotion: true })['--motion-scale']).toBe('0')
  })

  it('never lets an unvalidated value through, even past the type system', () => {
    const evil = theme((t) => {
      t.colors.background = 'red; background: url(https://x)'
      t.colors.cardStart = '#fff) ; background:url(x)'
      ;(t.shape as Record<string, unknown>)['radiusMedium'] = '4px; color: red'
      t.effects.shadowStrength = Number.NaN
      ;(t.motion as Record<string, unknown>)['durationScale'] = 'calc(1)'
      ;(t.colors as Record<string, unknown>)['--evil'] = '#fff'
    })
    const entries = themeToCssVars(evil)
    expect(entries.map(([n]) => n)).toEqual(THEME_CSS_VARS)
    const v = Object.fromEntries(entries)
    expect(v['--color-background']).toBe('#1e2030')
    expect(v['--card-background']).toBe('linear-gradient(to right, #414769, #2e324a)')
    expect(v['--radius-md']).toBe('8px')
    expect(v['--shadow-card']).toBe('0 2px 8px rgba(21, 21, 21, 0.35)')
    expect(v['--motion-scale']).toBe('1')
    for (const [, value] of entries) expect(value).not.toMatch(/[;{}]|url\(|var\(/)
  })
})

describe('applyTheme', () => {
  type Listener = (event: MediaQueryListEvent) => void

  /** A controllable `matchMedia` for the reduced-motion query. */
  function mockMatchMedia(initial: boolean) {
    const listeners = new Set<Listener>()
    const mql = {
      matches: initial,
      media: REDUCED_MOTION_QUERY,
      addEventListener: (_: string, l: Listener) => listeners.add(l),
      removeEventListener: (_: string, l: Listener) => listeners.delete(l),
    }
    const queries: string[] = []
    window.matchMedia = ((query: string) => {
      queries.push(query)
      return mql
    }) as unknown as typeof window.matchMedia
    return {
      listeners,
      queries,
      set(matches: boolean) {
        mql.matches = matches
        for (const l of Array.from(listeners)) l({ matches } as MediaQueryListEvent)
      },
    }
  }

  let target: HTMLElement
  const original = window.matchMedia

  beforeEach(() => {
    target = document.createElement('div')
  })

  afterEach(() => {
    clearTheme(target)
    window.matchMedia = original
  })

  it('uses the window that owns the target', () => {
    expect(target.ownerDocument.defaultView).toBe(window)
  })

  it('writes exactly the known names and their values', () => {
    applyTheme(DEFAULT_THEME, {}, target)
    expect(styleNames(target)).toEqual([...THEME_CSS_VARS, 'color-scheme'].toSorted())
    const written = THEME_CSS_VARS.map((name) => [name, target.style.getPropertyValue(name)])
    expect(written).toEqual(themeToCssVars(DEFAULT_THEME))
  })

  it('accepts a Vue reactive theme, as a store would hold it', () => {
    applyTheme(reactive(theme((t) => (t.colors.text = '#010203'))), {}, target)
    expect(target.style.getPropertyValue('--color-text')).toBe('#010203')
  })

  it('defaults to the document element', () => {
    const root = document.documentElement
    try {
      applyTheme(DEFAULT_THEME)
      expect(root.style.getPropertyValue('--color-background')).toBe('#1e2030')
    } finally {
      clearTheme()
    }
    expect(root.style.getPropertyValue('--color-background')).toBe('')
  })

  it('leaves properties set by someone else alone', () => {
    target.style.setProperty('--app-header-height', '48px')
    target.style.setProperty('color', 'red')
    applyTheme(DEFAULT_THEME, {}, target)
    applyTheme(
      theme((t) => (t.colors.text = '#000')),
      {},
      target,
    )
    expect(target.style.getPropertyValue('--app-header-height')).toBe('48px')
    expect(target.style.getPropertyValue('color')).toBe('red')
    clearTheme(target)
    expect(styleNames(target)).toEqual(['--app-header-height', 'color'])
  })

  it('overwrites values when a different theme is applied', () => {
    applyTheme(DEFAULT_THEME, {}, target)
    const next = theme((t) => {
      t.colors.background = '#000000'
      t.shape.radiusMedium = 2
      t.effects.shadows = false
    })
    applyTheme(next, {}, target)
    expect(target.style.getPropertyValue('--color-background')).toBe('#000000')
    expect(target.style.getPropertyValue('--radius-md')).toBe('2px')
    expect(SHADOW_VARS.map((name) => target.style.getPropertyValue(name))).toEqual(
      SHADOW_VARS.map(() => 'none'),
    )
    expect(styleNames(target)).toEqual([...THEME_CSS_VARS, 'color-scheme'].toSorted())
  })

  it('sets color-scheme from the background, and clearTheme removes it', () => {
    applyTheme(DEFAULT_THEME, {}, target)
    expect(target.style.getPropertyValue('color-scheme')).toBe('dark')
    applyTheme(LIGHT_THEME, {}, target)
    expect(target.style.getPropertyValue('color-scheme')).toBe('light')
    // The threshold is a relative luminance of 0.179: #757575 is just below, #767676 just above.
    applyTheme(
      theme((t) => (t.colors.background = '#757575')),
      {},
      target,
    )
    expect(target.style.getPropertyValue('color-scheme')).toBe('dark')
    applyTheme(
      theme((t) => (t.colors.background = '#767676')),
      {},
      target,
    )
    expect(target.style.getPropertyValue('color-scheme')).toBe('light')
    clearTheme(target)
    expect(target.style.getPropertyValue('color-scheme')).toBe('')
  })

  it('never writes theme text into color-scheme', () => {
    const hostile = theme()
    ;(hostile.colors as Record<string, unknown>).background = 'light; background: url(https://x)'
    applyTheme(hostile, {}, target)
    expect(target.style.getPropertyValue('color-scheme')).toBe('dark')
    expect(target.style.getPropertyValue('--color-background')).toBe('#1e2030')
  })

  it('sets --motion-scale to 0 for motion off, the user setting and the OS preference', () => {
    applyTheme(
      theme((t) => (t.motion.enabled = false)),
      {},
      target,
    )
    expect(target.style.getPropertyValue('--motion-scale')).toBe('0')

    applyTheme(DEFAULT_THEME, { reducedMotion: true }, target)
    expect(target.style.getPropertyValue('--motion-scale')).toBe('0')

    const media = mockMatchMedia(true)
    applyTheme(DEFAULT_THEME, {}, target)
    expect(media.queries).toEqual([REDUCED_MOTION_QUERY])
    expect(target.style.getPropertyValue('--motion-scale')).toBe('0')
  })

  it('follows the media query live', () => {
    const media = mockMatchMedia(false)
    applyTheme(
      theme((t) => (t.motion.durationScale = 2)),
      {},
      target,
    )
    expect(target.style.getPropertyValue('--motion-scale')).toBe('2')
    media.set(true)
    expect(target.style.getPropertyValue('--motion-scale')).toBe('0')
    media.set(false)
    expect(target.style.getPropertyValue('--motion-scale')).toBe('2')
  })

  it('keeps one listener per target and removes it on dispose', () => {
    const media = mockMatchMedia(false)
    const first = applyTheme(DEFAULT_THEME, {}, target)
    const second = applyTheme(DEFAULT_THEME, {}, target)
    expect(media.listeners.size).toBe(1)

    // An old disposer must not remove the newer listener.
    first()
    expect(media.listeners.size).toBe(1)

    second()
    expect(media.listeners.size).toBe(0)
    media.set(true)
    expect(target.style.getPropertyValue('--motion-scale')).toBe('1')
  })

  it('works without matchMedia', () => {
    // jsdom has no matchMedia unless a test adds one.
    ;(window as { matchMedia?: unknown }).matchMedia = undefined
    expect(() => applyTheme(DEFAULT_THEME, {}, target)()).not.toThrow()
    expect(target.style.getPropertyValue('--motion-scale')).toBe('1')
  })
})
