import { DARK_THEME, TOKENS, type Theme, type TokenSpec } from '@gtt/ui/theme'
import { expect, it } from 'vitest'
import { readToken, withToken } from './tokenValues'

const tokens: readonly TokenSpec[] = TOKENS

it('reads every token of the token list from a theme', () => {
  const read = tokens.map((token) => [token.path, readToken(DARK_THEME, token.path)])
  expect(read).toEqual(tokens.map((token) => [token.path, token.default]))
})

it('reads nothing for a path that is not in the theme', () => {
  expect(readToken(DARK_THEME, 'colors.nope')).toBeUndefined()
  expect(readToken(DARK_THEME, 'nope.text')).toBeUndefined()
  expect(readToken(DARK_THEME, 'version')).toBe(undefined)
  expect(readToken(DARK_THEME, 'colors')).toBeUndefined()
})

it('changes one value in a copy and leaves the theme alone', () => {
  const next = withToken(DARK_THEME, 'colors.text', '#000000')
  expect(next.colors.text).toBe('#000000')
  expect(DARK_THEME.colors.text).toBe('#DAE4FF')
  expect(next).not.toBe(DARK_THEME)
  const same = structuredClone(next) as Theme
  same.colors.text = '#DAE4FF'
  expect(same).toEqual(DARK_THEME)
})

it('does not add a value for an unknown section', () => {
  const next = withToken(DARK_THEME, 'nope.key', 1)
  expect(next).toEqual(DARK_THEME)
})
