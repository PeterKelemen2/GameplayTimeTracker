// ADR 0017: the cards need no large-text workaround. This test keeps it that way. Every color a card draws is
// listed here with its background, every pair is in the contrast table, and both built-in themes meet it. A card
// that starts to draw another color fails the source check until the new pair is listed (and added to the table).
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
import { sharedCss } from '../../test/css'

const HERE = import.meta.dirname
const read = (relative: string): string => readFileSync(join(HERE, relative), 'utf8')

/** The `<style>` blocks of a component, which is where its colors are. */
const styleOf = (source: string): string =>
  [...source.matchAll(/<style[^>]*>([\s\S]*?)<\/style>/g)].map((m) => m[1]).join('\n')

const CARD_FILES = readdirSync(HERE)
  .filter((name) => name.endsWith('.vue'))
  .map((name) => `./${name}`)
// The parts of a card that live elsewhere: the icon tile, the running badge, and the buttons and messages.
const SHARED_FILES = ['../../components/GameIcon.vue', '../../components/RunningBadge.vue']

type Pair = readonly [foreground: TokenPath, background: TokenPath, drawn: string]

/** What the cards draw, with the token behind each color. The card gradient is `cardStart` to `cardEnd`. */
const DRAWN: readonly Pair[] = [
  ['colors.text', 'colors.cardStart', 'name and values'],
  ['colors.text', 'colors.cardEnd', 'name and values'],
  ['colors.textMuted', 'colors.cardStart', 'the Playtime and Last played labels'],
  ['colors.textMuted', 'colors.cardEnd', 'the Playtime and Last played labels'],
  ['colors.running', 'colors.cardStart', 'the Playing badge'],
  ['colors.running', 'colors.cardEnd', 'the Playing badge'],
  ['colors.running', 'colors.background', 'the border of a running card, on the page'],
  ['colors.focusRing', 'colors.cardStart', 'the focus ring of the Play button, on the card'],
  ['colors.focusRing', 'colors.cardEnd', 'the focus ring of the Play button, on the card'],
  ['colors.focusRing', 'colors.background', 'the focus ring around a card, on the page'],
  ['colors.buttonText', 'colors.buttonPositive', 'the Play button'],
  ['colors.textMuted', 'colors.surface', 'the first letter of a game without an icon'],
  ['colors.text', 'colors.background', 'the message that a launch failed'],
]

/** Theme tokens by the CSS custom property that carries them, plus the derived card fills. */
const TOKEN_OF_VAR = new Map<string, readonly TokenPath[]>([
  ...TOKENS.flatMap((t) => (t.cssVar === null ? [] : [[t.cssVar, [t.path]] as const])),
  ['--card-background', ['colors.cardStart', 'colors.cardEnd']],
  ['--card-background-vertical', ['colors.cardStart', 'colors.cardEnd']],
])
const drawnTokens = new Set<TokenPath>(DRAWN.flatMap(([fg, bg]) => [fg, bg]))

describe('the colors the cards draw', () => {
  it.each([...CARD_FILES, ...SHARED_FILES])(
    '%s uses only colors that a listed pair covers',
    (file) => {
      const style = styleOf(read(file))
      const used = [...style.matchAll(/var\((--(?:color|card-background)[\w-]*)\)/g)].map(
        (m) => m[1]!,
      )
      for (const cssVar of used) {
        const tokens = TOKEN_OF_VAR.get(cssVar)
        expect(tokens, `${file} uses ${cssVar}, which is no theme token`).toBeDefined()
        for (const token of tokens ?? []) {
          expect(drawnTokens.has(token), `${file} draws ${token}, which no pair covers`).toBe(true)
        }
      }
      // No literal colors, and no text colors set with an opacity trick that no pair could check.
      expect(style).not.toMatch(/#[0-9a-fA-F]{3,8}\b|\b(?:rgba?|hsla?|oklch|oklab)\(/)
    },
  )

  it('finds the cards', () => {
    expect(CARD_FILES).toEqual(
      expect.arrayContaining(['./HorizontalCard.vue', './VerticalCard.vue', './CompactCard.vue']),
    )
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
  ])('every pair of the cards passes in %s, at any text size', (_, theme) => {
    const results = checkContrast(theme)
    for (const [foreground, background] of DRAWN) {
      const result = results.find((r) => r.foreground === foreground && r.background === background)
      expect(result?.passes, `${foreground} on ${background}: ${result?.ratio}`).toBe(true)
    }
  })
})

describe('the shared button styles', () => {
  const css = sharedCss()

  it('do not change a button fill on hover', () => {
    // `filter: brightness()` lightens the fill under the label. The Light theme's white-on-green Play button then
    // falls to 4.35:1, below the table's 4.5:1.
    expect(css).not.toMatch(/brightness\(/)
  })

  it('keep no rule that keeps muted text off cards (ADR 0012 is gone)', () => {
    expect(css).not.toMatch(/ADR 0012|never on a card/)
  })
})
