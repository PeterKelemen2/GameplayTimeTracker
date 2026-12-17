// The sessions part of the game page draws text and marks on the theme's surfaces (ADR 0017). This test keeps every
// color pair that it draws in the contrast table of frontend.md § Accessibility baseline, like the cards' test does:
//
//   - Each pair that the components draw is listed below, with the place where it shows. Every pair is a row of
//     the table, and both built-in themes meet it.
//   - The components' own styles may use only tokens of those pairs, and no literal colors.
//   - The components may use only the shared classes that are listed here, and the colors of those classes
//     (the shared CSS) must also be tokens of the listed pairs. A new shared class, or a new color in one of them, fails
//     until someone lists its pairs.
import {
  checkContrast,
  CONTRAST_PAIRS,
  DARK_THEME,
  LIGHT_THEME,
  TOKENS,
  type TokenPath,
} from '@gtt/ui/theme'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'
import { sharedCss } from '../test/css'

const HERE = import.meta.dirname
const read = (relative: string): string => readFileSync(join(HERE, relative), 'utf8')

const FILES = ['./SessionSection.vue', './SessionForm.vue', '../components/RunningBadge.vue']

type Pair = readonly [foreground: TokenPath, background: TokenPath, drawn: string]

/** What the sessions part draws. The section panel is `surface`. A row, a message and an input are `background`. */
const DRAWN: readonly Pair[] = [
  [
    'colors.text',
    'colors.surface',
    'the heading, the intro, the confirmation and the Cancel label',
  ],
  ['colors.text', 'colors.background', 'the text of a row, a message, an input and an icon button'],
  ['colors.textMuted', 'colors.surface', 'the hints and the loading text on the section'],
  [
    'colors.textMuted',
    'colors.background',
    'the Start and End labels, the source tag and the borders of an input or a quiet button',
  ],
  ['colors.running', 'colors.background', 'the Playing badge on a row'],
  ['colors.buttonText', 'colors.button', 'the Add session button'],
  ['colors.buttonText', 'colors.buttonNegative', 'the Confirm delete button'],
  ['colors.focusRing', 'colors.surface', 'the focus ring of a control on the section'],
  ['colors.focusRing', 'colors.background', 'the focus ring of a control on a row'],
]

/** Colors that carry no information that the text does not carry too: the outlines of panels, rows and messages. */
const DECORATIVE: readonly TokenPath[] = ['colors.border']

/** The shared classes (the shared CSS) that the components may use. */
const SHARED_CLASSES = new Set([
  'alert',
  'btn',
  'btn--negative',
  'btn--quiet',
  'field',
  'field__hint',
  'field__label',
  'form',
  'form-actions',
  'form-row',
  'icon',
  'icon-btn',
  'input',
  'muted',
  'notice',
  'panel',
  'row',
  'row__main',
  'rows',
  'tag',
])

const TOKEN_OF_VAR = new Map<string, TokenPath>(
  TOKENS.flatMap((t) => (t.cssVar === null ? [] : [[t.cssVar, t.path] as const])),
)
const drawnTokens = new Set<TokenPath>([...DRAWN.flatMap(([fg, bg]) => [fg, bg]), ...DECORATIVE])

const styleOf = (source: string): string =>
  [...source.matchAll(/<style[^>]*>([\s\S]*?)<\/style>/g)].map((m) => m[1]).join('\n')
const templateOf = (source: string): string =>
  /<template>([\s\S]*)<\/template>/.exec(source)?.[1] ?? ''
const colorVars = (css: string): string[] =>
  [...css.matchAll(/var\((--color-[\w-]+)\)/g)].map((m) => m[1]!)

describe('the colors the sessions part draws', () => {
  it.each(FILES)('%s uses only colors that a listed pair covers, and no literal color', (file) => {
    const style = styleOf(read(file))
    for (const cssVar of colorVars(style)) {
      const token = TOKEN_OF_VAR.get(cssVar)
      expect(token, `${file} uses ${cssVar}, which is no theme token`).toBeDefined()
      expect(drawnTokens.has(token!), `${file} draws ${token}, which no pair covers`).toBe(true)
    }
    expect(style).not.toMatch(/#[0-9a-fA-F]{3,8}\b|\b(?:rgba?|hsla?|oklch|oklab)\(/)
    // The badge's dot pulses (decorative, the label beside it does not). The session components do not fade anything.
    const fades = file.endsWith('RunningBadge.vue') ? '' : style
    expect(fades).not.toMatch(/opacity|filter\s*:/)
  })

  it.each(FILES.slice(0, 2))('%s uses only listed shared classes and its own', (file) => {
    const source = read(file)
    const own = new Set([...styleOf(source).matchAll(/\.([a-z][\w-]*)/g)].map((m) => m[1]!))
    const template = templateOf(source)
    // A class that Vue computes would escape this check, and so would an inline style.
    expect(template).not.toMatch(/:class=|v-bind:class|\sstyle=|:style=/)
    const used = [...template.matchAll(/\sclass="([^"]+)"/g)].flatMap((m) => m[1]!.split(/\s+/))
    for (const name of used) {
      expect(
        SHARED_CLASSES.has(name) || own.has(name),
        `${file} uses the class ${name}: list its colors in this test`,
      ).toBe(true)
    }
  })

  it('draws, in the shared classes, only colors of the listed pairs', () => {
    const css = sharedCss()
    const blocks = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)].map((m) => ({
      selectors: m[1]!.split(',').map((s) => s.trim()),
      body: m[2]!,
    }))
    for (const name of SHARED_CLASSES) {
      const pattern = new RegExp(`\\.${name}(?![\\w-])`)
      const found = blocks.filter((b) => b.selectors.some((s) => pattern.test(s)))
      // `.icon` and `.field` (and the like) may have no color at all, but a shared class must exist.
      expect(found.length, `the shared CSS has no rule for .${name}`).toBeGreaterThan(0)
      for (const block of found) {
        for (const cssVar of colorVars(block.body)) {
          const token = TOKEN_OF_VAR.get(cssVar)
          expect(token, `.${name} uses ${cssVar}, which is no theme token`).toBeDefined()
          expect(drawnTokens.has(token!), `.${name} draws ${token}, which no pair covers`).toBe(
            true,
          )
        }
        expect(block.body, `.${name} changes an opacity or a filter`).not.toMatch(/filter\s*:/)
      }
    }
  })

  it('does not fill a button with the border color on hover (that pair is not in the table)', () => {
    const css = sharedCss()
    expect(css).not.toMatch(/\.icon-btn:hover[^{}]*\{[^{}]*background/)
  })

  it.each(DRAWN)('%s on %s (%s) is in the contrast table', (foreground, background) => {
    const found = CONTRAST_PAIRS.find(
      (p) => p.foreground === foreground && p.background === background,
    )
    expect(found).toBeDefined()
    expect(found?.minimum).toBeGreaterThanOrEqual(foreground === 'colors.focusRing' ? 3 : 4.5)
  })

  it.each([
    ['Dark', DARK_THEME],
    ['Light', LIGHT_THEME],
  ])('every listed pair passes in %s, at any text size', (_, theme) => {
    const results = checkContrast(theme)
    for (const [foreground, background] of DRAWN) {
      const result = results.find((r) => r.foreground === foreground && r.background === background)
      expect(result?.passes, `${foreground} on ${background}: ${result?.ratio}`).toBe(true)
    }
  })
})
