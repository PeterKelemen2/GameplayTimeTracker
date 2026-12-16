import { afterEach, describe, expect, it } from 'vitest'
import {
  colorSchemeOf,
  DARK_THEME,
  DEFAULT_THEME,
  LIGHT_THEME,
  parseTheme,
  parseThemeJson,
  type Theme,
  type ThemeIssue,
} from './parse.ts'
import { MAX_THEME_BYTES, TOKENS } from './tokens.ts'

/** A plain, editable copy of the default theme as a document. */
function doc(): Record<string, Record<string, unknown>> & { version: unknown } {
  return JSON.parse(JSON.stringify(DEFAULT_THEME)) as never
}

function withValue(path: string, value: unknown): unknown {
  const d = doc()
  const [section, key] = path.split('.') as [string, string]
  const values = d[section]
  if (values) values[key] = value
  return d
}

function issueAt(issues: ThemeIssue[], path: string): ThemeIssue | undefined {
  return issues.find((i) => i.path === path)
}

describe('parseTheme', () => {
  it('round-trips the default theme with no issues', () => {
    const { theme, issues } = parseTheme(DEFAULT_THEME)
    expect(issues).toEqual([])
    expect(theme).toEqual(DEFAULT_THEME)
    expect(parseThemeJson(JSON.stringify(DEFAULT_THEME))).toEqual({
      theme: DEFAULT_THEME,
      issues: [],
    })
  })

  it('returns a fresh, editable copy', () => {
    const { theme } = parseTheme(DEFAULT_THEME)
    expect(theme).not.toBe(DEFAULT_THEME)
    expect(theme.colors).not.toBe(DEFAULT_THEME.colors)
    theme.colors.background = '#000'
    expect(DEFAULT_THEME.colors.background).toBe('#1E2030')
    expect(Object.isFrozen(DEFAULT_THEME.colors)).toBe(true)
  })

  it('contains every token', () => {
    const { theme } = parseTheme({ version: 1 })
    for (const t of TOKENS) {
      const [section, key] = t.path.split('.') as [keyof Theme, string]
      expect([t.path, (theme[section] as Record<string, unknown>)[key]]).toEqual([
        t.path,
        t.default,
      ])
    }
  })

  describe('colors', () => {
    it.each(['#abc', '#ABC', '#a1b2c3', '#A1B2C3', '#a1b2c3d4', '#00000000'])(
      'accepts %s',
      (color) => {
        const { theme, issues } = parseTheme(withValue('colors.background', color))
        expect(issues).toEqual([])
        expect(theme.colors.background).toBe(color)
      },
    )

    it.each([
      'red',
      'transparent',
      '#ff',
      '#abcd',
      '#fffff',
      '#fffffff',
      '#fffffffff',
      '#ggg',
      ' #fff',
      '#fff ',
      '#fff;',
      '#fff\n',
      '\n#fff',
      'fff',
      '#fff) ; background:url(x)',
      'red; background: url(https://x)',
      'var(--x)',
      'url(https://x)',
      'rgb(0, 0, 0)',
      '',
      0xffffff,
      null,
      true,
      ['#fff'],
      { toString: () => '#fff' },
    ])('rejects %j', (color) => {
      const { theme, issues } = parseTheme(withValue('colors.background', color))
      expect(theme.colors.background).toBe(DEFAULT_THEME.colors.background)
      expect(issueAt(issues, 'colors.background')?.code).toBe('invalid')
      expect(issues).toHaveLength(1)
    })
  })

  describe('numbers', () => {
    it.each([
      ['effects.shadowStrength', 0],
      ['effects.shadowStrength', 1],
      ['effects.shadowStrength', 0.5],
      ['shape.radiusMedium', 0],
      ['shape.radiusMedium', 32],
      ['shape.radiusMedium', 7.5],
      ['motion.durationScale', 0.25],
      ['motion.durationScale', 3],
    ])('accepts %s = %j', (path, value) => {
      const { theme, issues } = parseTheme(withValue(path, value))
      expect(issues).toEqual([])
      const [section, key] = path.split('.') as [keyof Theme, string]
      expect((theme[section] as Record<string, unknown>)[key]).toBe(value)
    })

    it.each([
      ['effects.shadowStrength', -0.0001],
      ['effects.shadowStrength', 1.0001],
      ['shape.radiusMedium', -1],
      ['shape.radiusMedium', 33],
      ['motion.durationScale', 0],
      ['motion.durationScale', 0.2],
      ['motion.durationScale', 3.01],
      ['effects.shadowStrength', Number.NaN],
      ['effects.shadowStrength', Number.POSITIVE_INFINITY],
      ['effects.shadowStrength', Number.NEGATIVE_INFINITY],
      ['shape.radiusMedium', '4'],
      ['shape.radiusMedium', '4px'],
      ['effects.shadowStrength', '0.5'],
      ['shape.radiusMedium', null],
      ['shape.radiusMedium', true],
      ['shape.radiusMedium', [4]],
      ['shape.radiusMedium', 4n],
    ])('rejects %s = %s', (path, value) => {
      const { theme, issues } = parseTheme(withValue(path, value))
      const [section, key] = path.split('.') as [keyof Theme, string]
      const defaults = DEFAULT_THEME[section] as Record<string, unknown>
      expect((theme[section] as Record<string, unknown>)[key]).toBe(defaults[key])
      expect(issueAt(issues, path)?.code).toBe('invalid')
      expect(issues).toHaveLength(1)
    })
  })

  describe('booleans', () => {
    it.each([true, false])('accepts %j', (value) => {
      const { theme, issues } = parseTheme(withValue('effects.shadows', value))
      expect(issues).toEqual([])
      expect(theme.effects.shadows).toBe(value)
    })

    it.each(['true', 'false', 1, 0, null, {}])('rejects %j', (value) => {
      const { theme, issues } = parseTheme(withValue('motion.enabled', value))
      expect(theme.motion.enabled).toBe(true)
      expect(issueAt(issues, 'motion.enabled')?.code).toBe('invalid')
    })
  })

  it('drops unknown keys and reports them', () => {
    const input = doc() as Record<string, unknown>
    input['author'] = 'Me'
    ;(input['colors'] as Record<string, unknown>)['sidebar'] = '#fff'
    const { theme, issues } = parseTheme(input)
    expect(theme).toEqual(DEFAULT_THEME)
    expect(Object.keys(theme)).not.toContain('author')
    expect(Object.keys(theme.colors)).not.toContain('sidebar')
    expect(issues.map((i) => [i.path, i.code])).toEqual([
      ['author', 'unknown-key'],
      ['colors.sidebar', 'unknown-key'],
    ])
  })

  it('accepts the name of an exported theme file without a report, and drops it', () => {
    const input = doc() as Record<string, unknown>
    input['name'] = 'Mine'
    const { theme, issues } = parseTheme(input)
    expect(issues).toEqual([])
    expect(Object.keys(theme)).not.toContain('name')
  })

  describe('missing and invalid values come from the built-in theme with the same color scheme', () => {
    it('fills a light document from Light', () => {
      const { theme, issues } = parseTheme({ version: 1, colors: { background: '#FAFAFA' } })
      expect(issues.length).toBeGreaterThan(0)
      expect(theme.colors.background).toBe('#FAFAFA')
      expect(theme.colors.text).toBe(LIGHT_THEME.colors.text)
      expect(theme.colors.buttonText).toBe(LIGHT_THEME.colors.buttonText)
      expect(theme.effects.shadowStrength).toBe(LIGHT_THEME.effects.shadowStrength)
      expect(colorSchemeOf(theme)).toBe('light')
    })

    it('fills a dark document from Dark', () => {
      const { theme } = parseTheme({ version: 1, colors: { background: '#101010', text: 'red' } })
      expect(theme.colors.background).toBe('#101010')
      expect(theme.colors.text).toBe(DARK_THEME.colors.text)
      expect(theme.colors.surface).toBe(DARK_THEME.colors.surface)
    })

    it.each([
      ['missing', undefined],
      ['invalid', 'white'],
      ['not a string', 0xffffff],
    ])('treats a document whose background is %s as dark', (_, background) => {
      const colors: Record<string, unknown> = { text: '#000000' }
      if (background !== undefined) colors['background'] = background
      const { theme } = parseTheme({ version: 1, colors })
      expect(theme.colors.background).toBe(DARK_THEME.colors.background)
      expect(theme.colors.text).toBe('#000000')
      expect(theme.colors.surface).toBe(DARK_THEME.colors.surface)
    })

    it('uses the luminance threshold of 0.179', () => {
      expect(
        colorSchemeOf(parseTheme({ version: 1, colors: { background: '#757575' } }).theme),
      ).toBe('dark')
      expect(
        colorSchemeOf(parseTheme({ version: 1, colors: { background: '#767676' } }).theme),
      ).toBe('light')
    })

    it('uses Dark for a document it cannot read', () => {
      const light = { version: 2, colors: { background: '#FFFFFF' } }
      expect(parseTheme(light).theme).toEqual(DARK_THEME)
    })
  })

  it('removes control and bidi characters from reported keys, and never splits a surrogate pair', () => {
    const input = doc() as Record<string, unknown>
    input['a\u202Eb\u0000c'] = 1
    input[`${'x'.repeat(63)}😀tail`] = 1
    const paths = parseTheme(input).issues.map((i) => i.path)
    expect(paths[0]).toBe('a?b?c')
    expect(paths[1]).toBe(`${'x'.repeat(63)}😀…`)
  })

  it('caps the number of unknown-key reports and the key length', () => {
    const input = doc() as Record<string, unknown>
    for (let i = 0; i < 1000; i++) input[`k${i}`] = i
    input['x'.repeat(10_000)] = 1
    const { issues } = parseTheme(input)
    expect(issues.length).toBeLessThanOrEqual(20)
    const long = parseTheme({ ...doc(), ['y'.repeat(10_000)]: 1 }).issues[0]
    expect(long?.path.length).toBeLessThanOrEqual(65)
  })

  it.each([
    ['missing', undefined],
    ['2', 2],
    ['0', 0],
    ['"1"', '1'],
    ['1.5', 1.5],
    ['null', null],
  ])('uses the default theme for version %s', (_, version) => {
    const input = withValue('colors.background', '#000') as Record<string, unknown>
    if (version === undefined) delete input['version']
    else input['version'] = version
    const { theme, issues } = parseTheme(input)
    expect(theme).toEqual(DEFAULT_THEME)
    expect(issues).toEqual([
      expect.objectContaining({ path: 'version', code: 'unsupported-version' }),
    ])
  })

  it.each([
    ['null', null],
    ['undefined', undefined],
    ['a string', '{"version":1}'],
    ['a number', 1],
    ['an array', [1]],
    ['a Date', new Date()],
    [
      'a class instance',
      new (class Theme {
        version = 1
      })(),
    ],
    ['a function', () => 1],
  ])('rejects %s as the document', (_, input) => {
    const { theme, issues } = parseTheme(input)
    expect(theme).toEqual(DEFAULT_THEME)
    expect(issues).toEqual([expect.objectContaining({ path: '', code: 'not-object' })])
  })

  it('reports missing sections and keys, and sections that are not objects', () => {
    const input = doc()
    delete input['motion']
    input['shape'] = [1, 2, 3] as never
    delete input['colors']?.['text']
    const { theme, issues } = parseTheme(input)
    expect(theme).toEqual(DEFAULT_THEME)
    expect(issues.map((i) => [i.path, i.code])).toEqual([
      ['colors.text', 'missing'],
      ['shape', 'invalid'],
      ['motion', 'missing'],
    ])
  })

  describe('prototype pollution', () => {
    afterEach(() => {
      for (const key of ['polluted', 'x', 'y', 'background']) {
        delete (Object.prototype as Record<string, unknown>)[key]
      }
    })

    it('ignores __proto__, constructor and prototype keys from JSON', () => {
      const text = `{
        "version": 1,
        "__proto__": { "polluted": true },
        "constructor": { "prototype": { "x": 1 } },
        "prototype": { "y": 1 },
        "colors": {
          "__proto__": { "background": "#000" },
          "constructor": { "prototype": { "polluted": true } },
          "background": "#123"
        }
      }`
      const { theme, issues } = parseThemeJson(text)
      const probe: Record<string, unknown> = {}
      expect(probe['polluted']).toBeUndefined()
      expect(probe['x']).toBeUndefined()
      expect(probe['y']).toBeUndefined()
      expect(probe['background']).toBeUndefined()
      expect(Object.getPrototypeOf(theme)).toBe(Object.prototype)
      expect(Object.getPrototypeOf(theme.colors)).toBe(Object.prototype)
      expect(Object.hasOwn(theme, '__proto__')).toBe(false)
      expect(Object.hasOwn(theme.colors, 'constructor')).toBe(false)
      expect(theme.colors.background).toBe('#123')
      const unknown = issues.filter((i) => i.code === 'unknown-key')
      expect(unknown.map((i) => i.path).toSorted()).toEqual(
        [
          'colors.__proto__',
          'colors.constructor',
          'constructor',
          'prototype',
          '__proto__',
        ].toSorted(),
      )
    })

    it('does not take values from the prototype chain', () => {
      const colors = Object.create({ background: '#000' }) as Record<string, unknown>
      const { theme } = parseTheme({ ...doc(), colors })
      expect(theme.colors.background).toBe(DEFAULT_THEME.colors.background)
    })
  })

  it('never runs getters on the input', () => {
    let called = false
    const colors = { ...doc()['colors'] }
    Object.defineProperty(colors, 'background', {
      enumerable: true,
      get() {
        called = true
        return '#000'
      },
    })
    const { theme, issues } = parseTheme({ ...doc(), colors })
    expect(called).toBe(false)
    expect(theme.colors.background).toBe(DEFAULT_THEME.colors.background)
    expect(issueAt(issues, 'colors.background')?.code).toBe('invalid')
  })

  it('never throws, even for hostile proxies', () => {
    const hostile = new Proxy(
      {},
      {
        getOwnPropertyDescriptor() {
          throw new Error('boom')
        },
        ownKeys() {
          throw new Error('boom')
        },
      },
    )
    const { proxy, revoke } = Proxy.revocable({}, {})
    revoke()
    for (const input of [hostile, proxy, { version: 1, colors: hostile }]) {
      expect(() => parseTheme(input)).not.toThrow()
      expect(parseTheme(input).theme).toEqual(DEFAULT_THEME)
    }
  })
})

describe('parseThemeJson', () => {
  it('accepts a file of exactly 256 KiB', () => {
    const text = JSON.stringify(DEFAULT_THEME)
    const padded = text + ' '.repeat(MAX_THEME_BYTES - text.length)
    expect(new TextEncoder().encode(padded).length).toBe(MAX_THEME_BYTES)
    expect(parseThemeJson(padded).issues).toEqual([])
  })

  it('rejects a file one byte over 256 KiB without parsing it', () => {
    const text = JSON.stringify(DEFAULT_THEME)
    const padded = text + ' '.repeat(MAX_THEME_BYTES - text.length + 1)
    const { theme, issues } = parseThemeJson(padded)
    expect(theme).toEqual(DEFAULT_THEME)
    expect(issues).toEqual([expect.objectContaining({ code: 'too-large' })])
  })

  it('counts UTF-8 bytes, not characters', () => {
    // 100 000 characters, 200 000 bytes in the key, plus the rest of the document.
    const text = JSON.stringify({ ...DEFAULT_THEME, ['é'.repeat(100_000)]: 1 }).replace(
      '"version"',
      `"pad":"${'é'.repeat(40_000)}","version"`,
    )
    expect(text.length).toBeLessThan(MAX_THEME_BYTES)
    expect(parseThemeJson(text).issues).toEqual([expect.objectContaining({ code: 'too-large' })])
  })

  it.each(['', '{', '{"version": 1,}', 'NaN', "{'version': 1}"])(
    'reports invalid JSON %j',
    (text) => {
      const { theme, issues } = parseThemeJson(text)
      expect(theme).toEqual(DEFAULT_THEME)
      expect(issues).toEqual([expect.objectContaining({ code: 'invalid-json' })])
    },
  )

  it('accepts a byte-order mark', () => {
    expect(parseThemeJson(`﻿${JSON.stringify(DEFAULT_THEME)}`).issues).toEqual([])
  })

  it('treats a non-string argument as a bad document', () => {
    expect(parseThemeJson(42 as never).issues).toEqual([
      expect.objectContaining({ code: 'not-object' }),
    ])
  })
})
