// Strict normalisation of theme documents (desktop.md § Themes). Theme files can come from other people, so this
// code never throws, never copies input objects, and reads only the keys named in the token list.

import { isHexColor } from './color.ts'
import { MAX_THEME_BYTES, THEME_VERSION, TOKENS, type TokenSpec } from './tokens.ts'

type Token = (typeof TOKENS)[number]
type SectionOf<P> = P extends `${infer S}.${string}` ? S : never
type ValueOf<T extends Token> = T['kind'] extends 'color'
  ? string
  : T['kind'] extends 'boolean'
    ? boolean
    : number

export type ThemeSection = SectionOf<Token['path']>
export type TokenPath = Token['path']

/** A theme document with every value present and valid. The shape is generated from TOKENS. */
export type Theme = { version: typeof THEME_VERSION } & {
  [S in ThemeSection]: {
    [T in Token as T['path'] extends `${S}.${infer K}` ? K : never]: ValueOf<T>
  }
}

export type ThemeIssueCode =
  | 'not-object'
  | 'too-large'
  | 'invalid-json'
  | 'unsupported-version'
  | 'missing'
  | 'invalid'
  | 'unknown-key'

export interface ThemeIssue {
  /** Dotted path of the offending value, `''` for the whole document. Unknown keys are cut to 64 characters. */
  path: string
  code: ThemeIssueCode
  message: string
}

export interface ThemeParseResult {
  /** Always a complete, valid theme: every missing or invalid value is the Dark default. */
  theme: Theme
  issues: ThemeIssue[]
}

const MAX_UNKNOWN_KEY_ISSUES = 20
const MAX_KEY_LENGTH = 64

function splitPath(path: string): [string, string] {
  const dot = path.indexOf('.')
  return [path.slice(0, dot), path.slice(dot + 1)]
}

const SECTIONS: readonly string[] = [...new Set(TOKENS.map((t) => splitPath(t.path)[0]))]
const TOP_LEVEL_KEYS = new Set(['version', ...SECTIONS])
const SECTION_KEYS = new Map<string, Set<string>>(
  SECTIONS.map((s) => [
    s,
    new Set(TOKENS.filter((t) => splitPath(t.path)[0] === s).map((t) => splitPath(t.path)[1])),
  ]),
)

/** Builds a fresh theme from the token defaults. Keys come from TOKENS only. */
function defaultThemeObject(): Theme {
  const theme: Record<string, unknown> = { version: THEME_VERSION }
  for (const section of SECTIONS) theme[section] = {}
  for (const token of TOKENS) {
    const [section, key] = splitPath(token.path)
    ;(theme[section] as Record<string, unknown>)[key] = token.default
  }
  return theme as Theme
}

function deepFreeze<T extends object>(value: T): Readonly<T> {
  for (const child of Object.values(value)) {
    if (typeof child === 'object' && child !== null) deepFreeze(child)
  }
  return Object.freeze(value)
}

/** The built-in Dark theme. Frozen; `parseTheme` returns fresh copies you can edit. */
export const DEFAULT_THEME: Readonly<Theme> = deepFreeze(defaultThemeObject())

/** A plain, non-array object, as `JSON.parse` makes. */
function isRecord(value: unknown): value is Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
  const proto: unknown = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

type Read = { present: false } | { present: true; value: unknown }

/**
 * Reads an own data property without running getters or walking the prototype chain, so `__proto__`,
 * `constructor` and accessor tricks have no effect.
 */
function readOwn(obj: Record<string, unknown>, key: string): Read {
  const descriptor = Object.getOwnPropertyDescriptor(obj, key)
  if (descriptor === undefined) return { present: false }
  return { present: true, value: 'value' in descriptor ? descriptor.value : undefined }
}

/** Returns the value if it is valid for the token, or `undefined`. */
export function validateTokenValue(
  token: TokenSpec,
  value: unknown,
): string | number | boolean | undefined {
  switch (token.kind) {
    case 'color':
      return isHexColor(value) ? value : undefined
    case 'boolean':
      return typeof value === 'boolean' ? value : undefined
    case 'px':
    case 'number':
      return typeof value === 'number' &&
        Number.isFinite(value) &&
        value >= token.min &&
        value <= token.max
        ? value
        : undefined
  }
}

function expectation(token: TokenSpec): string {
  switch (token.kind) {
    case 'color':
      return 'a color in #RGB, #RRGGBB or #RRGGBBAA form'
    case 'boolean':
      return 'true or false'
    case 'px':
    case 'number':
      return `a number from ${token.min} to ${token.max}`
  }
}

/**
 * A key from the file, safe to show in the issue list: control and formatting characters (including bidi
 * overrides) become `?`, and the text is cut on code points, never inside a surrogate pair.
 */
function displayKey(key: string): string {
  const chars = Array.from(key.replace(/[\p{Cc}\p{Cf}]/gu, '?'))
  return chars.length > MAX_KEY_LENGTH
    ? `${chars.slice(0, MAX_KEY_LENGTH).join('')}…`
    : chars.join('')
}

function reportUnknownKeys(
  obj: Record<string, unknown>,
  known: Set<string>,
  prefix: string,
  issues: ThemeIssue[],
  budget: { left: number },
): void {
  for (const key of Object.keys(obj)) {
    if (known.has(key)) continue
    if (budget.left === 0) return
    budget.left -= 1
    const path = `${prefix}${displayKey(key)}`
    issues.push({
      path,
      code: 'unknown-key',
      message:
        budget.left === 0
          ? `Unknown key "${path}" was dropped (further unknown keys are dropped without a report).`
          : `Unknown key "${path}" was dropped.`,
    })
  }
}

function parseInto(input: unknown, theme: Theme, issues: ThemeIssue[]): void {
  if (!isRecord(input)) {
    issues.push({ path: '', code: 'not-object', message: 'A theme must be a JSON object.' })
    return
  }
  const version = readOwn(input, 'version')
  if (!version.present || version.value !== THEME_VERSION) {
    issues.push({
      path: 'version',
      code: 'unsupported-version',
      message: `Only theme version ${THEME_VERSION} is supported; the default theme was used.`,
    })
    return
  }

  const budget = { left: MAX_UNKNOWN_KEY_ISSUES }
  reportUnknownKeys(input, TOP_LEVEL_KEYS, '', issues, budget)

  const out = theme as unknown as Record<string, Record<string, unknown>>
  for (const section of SECTIONS) {
    const raw = readOwn(input, section)
    if (!raw.present) {
      issues.push({
        path: section,
        code: 'missing',
        message: `"${section}" is missing; defaults were used.`,
      })
      continue
    }
    if (!isRecord(raw.value)) {
      issues.push({
        path: section,
        code: 'invalid',
        message: `"${section}" must be an object; defaults were used.`,
      })
      continue
    }
    const values = raw.value
    reportUnknownKeys(values, SECTION_KEYS.get(section) ?? new Set(), `${section}.`, issues, budget)
    for (const token of TOKENS) {
      const [tokenSection, key] = splitPath(token.path)
      if (tokenSection !== section) continue
      const read = readOwn(values, key)
      if (!read.present) {
        issues.push({
          path: token.path,
          code: 'missing',
          message: `"${token.path}" is missing; the default was used.`,
        })
        continue
      }
      const valid = validateTokenValue(token, read.value)
      if (valid === undefined) {
        issues.push({
          path: token.path,
          code: 'invalid',
          message: `"${token.path}" must be ${expectation(token)}; the default was used.`,
        })
        continue
      }
      const target = out[section]
      if (target) target[key] = valid
    }
  }
}

/**
 * Normalises any value into a complete, valid theme. Never throws. Unknown keys are dropped; missing or invalid
 * values take the Dark default. Every problem is listed in `issues`.
 */
export function parseTheme(input: unknown): ThemeParseResult {
  const issues: ThemeIssue[] = []
  const theme = defaultThemeObject()
  try {
    parseInto(input, theme, issues)
    return { theme, issues }
  } catch {
    // Only exotic inputs (revoked proxies, throwing traps) get here. Start over from the defaults.
    return {
      theme: defaultThemeObject(),
      issues: [{ path: '', code: 'not-object', message: 'The theme could not be read.' }],
    }
  }
}

/** UTF-8 byte length without allocating for strings that are clearly too large. */
function exceedsLimit(text: string): boolean {
  // Every UTF-16 code unit takes at least one UTF-8 byte.
  if (text.length > MAX_THEME_BYTES) return true
  return new TextEncoder().encode(text).length > MAX_THEME_BYTES
}

/** Parses the text of a `.gtt-theme.json` file. Never throws. Rejects text over 256 KiB without parsing it. */
export function parseThemeJson(text: string): ThemeParseResult {
  if (typeof text !== 'string') return parseTheme(undefined)
  if (exceedsLimit(text)) {
    return {
      theme: defaultThemeObject(),
      issues: [
        {
          path: '',
          code: 'too-large',
          message: `Theme files can be at most ${MAX_THEME_BYTES / 1024} KiB.`,
        },
      ],
    }
  }
  let data: unknown
  try {
    // Tolerate the byte-order mark some Windows editors write.
    data = JSON.parse(text.startsWith('﻿') ? text.slice(1) : text)
  } catch {
    return {
      theme: defaultThemeObject(),
      issues: [{ path: '', code: 'invalid-json', message: 'The theme file is not valid JSON.' }],
    }
  }
  return parseTheme(data)
}
