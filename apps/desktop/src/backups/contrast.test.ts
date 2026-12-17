// The save backup UI draws text and marks on the theme's surfaces (ADR 0017). This test keeps every color pair that it
// draws in the contrast table of frontend.md § Accessibility baseline, as `transfer/contrast.test.ts` does for the
// import UI:
//
//   - Each pair that the components draw is listed below, with the place where it shows. Every pair is a row of the
//     table, and both built-in themes meet it.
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
import { readdirSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'
import { sharedCss } from '../test/css'

const HERE = import.meta.dirname
const read = (relative: string): string => readFileSync(join(HERE, relative), 'utf8')

/** Every component of the save backup UI: the game page's section and the settings section. */
const FILES = [
  './BackupSection.vue',
  './BackupSettingsForm.vue',
  './RetentionPolicy.vue',
  './BackupNow.vue',
  './BackupProgress.vue',
  './SnapshotList.vue',
  './SnapshotFiles.vue',
  './RestoreDialog.vue',
  '../settings/BackupRootSection.vue',
]

type Pair = readonly [foreground: TokenPath, background: TokenPath, drawn: string]

/**
 * What the save backup UI draws. The section and the dialog are panels (`surface`). A snapshot row, a message, an
 * input and the box of a file list are `background`.
 */
const DRAWN: readonly Pair[] = [
  [
    'colors.text',
    'colors.surface',
    'the headings, the legends, the labels, the sentences, and the text of the dialog',
  ],
  [
    'colors.text',
    'colors.background',
    'the text of a snapshot row, a message, an input, a select, a path in code, and the quiet buttons',
  ],
  [
    'colors.textMuted',
    'colors.surface',
    'the hints, the help lines, the loading text and the numbers under a progress bar',
  ],
  [
    'colors.textMuted',
    'colors.background',
    'the Note label and the sizes in a row, the trigger tag, the help of a radio row, and the border of an input or a quiet button',
  ],
  [
    'colors.buttonText',
    'colors.button',
    'the Choose folder…, Back up now, Save settings, Restore…, Close and Change folder… buttons',
  ],
  [
    'colors.focusRing',
    'colors.surface',
    'the focus ring of a control on the section or the dialog',
  ],
  [
    'colors.focusRing',
    'colors.background',
    'the focus ring of a control in a snapshot row, a message or a file list',
  ],
]

/**
 * Colors that carry no information that the text does not carry too: the outlines of panels, rows and file lists, and
 * the bar on the left of an alert, whose text and role say the same.
 */
const DECORATIVE: readonly TokenPath[] = ['colors.border', 'colors.buttonNegative']

/** The shared classes (the shared CSS) that the components may use. */
const SHARED_CLASSES = new Set([
  'alert',
  'btn',
  'btn--quiet',
  'field',
  'field__hint',
  'field__label',
  'form',
  'form-actions',
  'form-row',
  'icon',
  'input',
  'muted',
  'notice',
  'panel',
  'row',
  'row__main',
  'rows',
  'select',
  'tag',
  'visually-hidden',
])

const TOKEN_OF_VAR = new Map<string, TokenPath>(
  TOKENS.flatMap((t) => (t.cssVar === null ? [] : [[t.cssVar, t.path] as const])),
)
const drawnTokens = new Set<TokenPath>([...DRAWN.flatMap(([fg, bg]) => [fg, bg]), ...DECORATIVE])

/** The style blocks of a component, without their comments. */
const styleOf = (source: string): string =>
  [...source.matchAll(/<style[^>]*>([\s\S]*?)<\/style>/g)]
    .map((m) => m[1]!.replace(/\/\*[\s\S]*?\*\//g, ''))
    .join('\n')
const templateOf = (source: string): string =>
  /<template>([\s\S]*)<\/template>/.exec(source)?.[1] ?? ''
const colorVars = (css: string): string[] =>
  [...css.matchAll(/var\((--color-[\w-]+)\)/g)].map((m) => m[1]!)

/** The classes that the components style themselves. */
const OWN_CLASSES = new Set(
  FILES.flatMap((file) => [...styleOf(read(file)).matchAll(/\.([a-z][\w-]*)/g)].map((m) => m[1]!)),
)

describe('the colors the save backup UI draws', () => {
  it.each(FILES)('%s uses only colors that a listed pair covers, and no literal color', (file) => {
    const style = styleOf(read(file))
    for (const cssVar of colorVars(style)) {
      const token = TOKEN_OF_VAR.get(cssVar)
      expect(token, `${file} uses ${cssVar}, which is no theme token`).toBeDefined()
      expect(drawnTokens.has(token!), `${file} draws ${token}, which no pair covers`).toBe(true)
    }
    expect(style).not.toMatch(/#[0-9a-fA-F]{3,8}\b|\b(?:rgba?|hsla?|oklch|oklab)\(/)
    // Nothing fades: a faded text color would be a pair that no row of the table checks.
    expect(style).not.toMatch(/opacity|filter\s*:/)
  })

  it.each(FILES)('%s uses only listed shared classes and its own, with no inline style', (file) => {
    const template = templateOf(read(file))
    // A class that Vue computes would escape this check, and so would an inline style.
    expect(template).not.toMatch(/:class=|v-bind:class|\sstyle=|:style=/)
    const used = [...template.matchAll(/\sclass="([^"]+)"/g)].flatMap((m) => m[1]!.split(/\s+/))
    for (const name of used) {
      expect(
        SHARED_CLASSES.has(name) || OWN_CLASSES.has(name),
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
      expect(found.length, `the shared CSS has no rule for .${name}`).toBeGreaterThan(0)
      for (const block of found) {
        for (const cssVar of colorVars(block.body)) {
          const token = TOKEN_OF_VAR.get(cssVar)
          expect(token, `.${name} uses ${cssVar}, which is no theme token`).toBeDefined()
          expect(drawnTokens.has(token!), `.${name} draws ${token}, which no pair covers`).toBe(
            true,
          )
        }
        expect(block.body, `.${name} changes a filter`).not.toMatch(/filter\s*:/)
      }
    }
  })

  it('does not fill a button with another color on hover (that pair is not in the table)', () => {
    expect(sharedCss()).not.toMatch(/\.btn:hover[^{}]*\{[^{}]*background/)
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

  it('lists every component of the save backup UI', () => {
    // A new component in this folder must be listed, or its colors escape the checks above.
    const found = readdirSync(HERE)
      .filter((name) => name.endsWith('.vue'))
      .map((name) => `./${name}`)
    for (const file of found) expect(FILES, `${file} is not checked`).toContain(file)
    expect(found.length).toBeGreaterThanOrEqual(5)
  })
})
