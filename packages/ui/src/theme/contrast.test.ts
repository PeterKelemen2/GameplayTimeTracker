import { describe, expect, it } from 'vitest'
import { parseHexColor, type Rgba } from './color.ts'
import { checkContrast, CONTRAST_PAIRS, contrastRatio } from './contrast.ts'
import { DARK_THEME, LIGHT_THEME, parseTheme, type Theme } from './parse.ts'
import { TOKENS } from './tokens.ts'

function rgba(hex: string): Rgba {
  const color = parseHexColor(hex)
  if (color === null) throw new Error(hex)
  return color
}

function withColors(colors: Partial<Record<keyof Theme['colors'], string>>): Theme {
  const theme = parseTheme(DARK_THEME).theme
  Object.assign(theme.colors, colors)
  return theme
}

describe('contrastRatio', () => {
  it('gives the WCAG values', () => {
    expect(contrastRatio(rgba('#000'), rgba('#fff'))).toBeCloseTo(21, 5)
    expect(contrastRatio(rgba('#fff'), rgba('#000'))).toBeCloseTo(21, 5)
    expect(contrastRatio(rgba('#777'), rgba('#777'))).toBe(1)
    // ADR 0017's numbers for the two Dark pairs it fixed.
    expect(contrastRatio(rgba('#DAE4FF'), rgba('#2C6893'))).toBeCloseTo(4.71, 2)
    expect(contrastRatio(rgba('#B0B8D9'), rgba('#414769'))).toBeCloseTo(4.59, 2)
    // …and v2's values, which failed.
    expect(contrastRatio(rgba('#DAE4FF'), rgba('#3377A6'))).toBeCloseTo(3.82, 2)
    expect(contrastRatio(rgba('#9AA3C7'), rgba('#414769'))).toBeCloseTo(3.62, 2)
  })
})

describe('CONTRAST_PAIRS', () => {
  it('is the frontend.md table, pair by pair', () => {
    const text = ['text', 'textMuted', 'running']
    const surfaces = ['background', 'surface', 'cardStart', 'cardEnd']
    const marks = ['focusRing', 'progressStart', 'progressEnd']
    const want = [
      ...text.flatMap((f) => surfaces.map((b) => [f, b, 4.5])),
      ['button', 'background', 4.5],
      ['button', 'surface', 4.5],
      ['buttonText', 'button', 4.5],
      ['buttonText', 'buttonPositive', 4.5],
      ['buttonText', 'buttonNegative', 4.5],
      ['footerText', 'footer', 4.5],
      ...marks.flatMap((f) => surfaces.map((b) => [f, b, 3])),
    ].map(([f, b, minimum]) => ({
      foreground: `colors.${f}`,
      background: `colors.${b}`,
      minimum,
    }))
    expect(CONTRAST_PAIRS).toEqual(want)
  })

  it('names only color tokens', () => {
    const colors = new Set<string>(TOKENS.filter((t) => t.kind === 'color').map((t) => t.path))
    for (const pair of CONTRAST_PAIRS) {
      expect(colors.has(pair.foreground)).toBe(true)
      expect(colors.has(pair.background)).toBe(true)
    }
  })
})

describe('checkContrast', () => {
  it.each([
    ['Dark', DARK_THEME],
    ['Light', LIGHT_THEME],
  ])('%s meets every pair (ADR 0017)', (_, theme) => {
    const failing = checkContrast(theme).filter((r) => !r.passes)
    expect(failing).toEqual([])
  })

  it("finds Dark's tightest pair at 4.59:1", () => {
    const results = checkContrast(DARK_THEME).filter((r) => r.minimum === 4.5)
    const tightest = results.toSorted((a, b) => a.ratio - b.ratio)[0]
    expect(tightest).toMatchObject({
      foreground: 'colors.textMuted',
      background: 'colors.cardStart',
      ratio: 4.59,
    })
  })

  it('reports a failing pair with its ratio', () => {
    const results = checkContrast(withColors({ footer: '#3377A6' }))
    const footer = results.find((r) => r.background === 'colors.footer')
    // 3.8199…: rounded down, so a ratio just under a minimum never shows as the minimum.
    expect(footer).toMatchObject({ passes: false, ratio: 3.81, minimum: 4.5 })
    expect(results.filter((r) => !r.passes)).toHaveLength(1)
  })

  it('lays a translucent foreground over its background', () => {
    // White at alpha 0 on the footer is the footer itself: ratio 1.
    const results = checkContrast(withColors({ footerText: '#FFFFFF00' }))
    expect(results.find((r) => r.background === 'colors.footer')).toMatchObject({
      ratio: 1,
      passes: false,
    })
  })

  it('fails a pair whose color is not a color', () => {
    const theme = withColors({})
    ;(theme.colors as Record<string, unknown>).text = 'red'
    const text = checkContrast(theme).filter((r) => r.foreground === 'colors.text')
    expect(text.every((r) => !r.passes && r.ratio === 1)).toBe(true)
  })
})
