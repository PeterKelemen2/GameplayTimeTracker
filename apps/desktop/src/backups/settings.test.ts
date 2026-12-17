import { describe, expect, it } from 'vitest'
import { backupConfig } from '../test/fixtures'
import { buildPatch, mergeDraft, parseGlobs, sameDraft, toDraft } from './settings'

describe('parseGlobs', () => {
  it('takes one glob from each line, trimmed, and drops the empty lines', () => {
    expect(parseGlobs('*.sav\n\n  profile*/**  \r\n\t\ncache/**')).toEqual([
      '*.sav',
      'profile*/**',
      'cache/**',
    ])
  })

  it('gives no glob for an empty box', () => {
    expect(parseGlobs('')).toEqual([])
    expect(parseGlobs(' \n \n')).toEqual([])
  })
})

describe('toDraft', () => {
  it('shows a stored config as the form holds it', () => {
    const draft = toDraft(
      backupConfig({
        auto_enabled: true,
        min_session_minutes: 15,
        include_globs: ['a', 'b'],
        exclude_globs: null,
        auto_keep_last: 5,
        auto_keep_days: null,
        auto_keep_rule: 'and',
      }),
    )
    expect(draft).toEqual({
      autoEnabled: true,
      minSessionMinutes: 15,
      include: 'a\nb',
      exclude: '',
      auto: { last: 5, days: '', rule: 'and' },
      manual: { last: '', days: '', rule: 'or' },
    })
  })
})

describe('sameDraft', () => {
  it('ignores the blanks and the empty lines in a glob box, and the spacing of a number', () => {
    const config = backupConfig({ include_globs: ['a'] })
    const draft = toDraft(config)
    draft.include = '\n a \n'
    draft.minSessionMinutes = ' 60 '
    expect(sameDraft(draft, toDraft(config))).toBe(true)
  })

  it('sees a real change', () => {
    const config = backupConfig()
    const draft = toDraft(config)
    draft.auto.rule = 'and'
    expect(sameDraft(draft, toDraft(config))).toBe(false)
  })
})

describe('buildPatch', () => {
  const config = backupConfig()

  it('is empty when nothing changed: every field stays as it is', () => {
    expect(buildPatch(config, toDraft(config))).toEqual({ patch: {}, problems: {} })
  })

  it('holds only the fields that changed', () => {
    const draft = toDraft(config)
    draft.autoEnabled = true
    draft.minSessionMinutes = '15'
    expect(buildPatch(config, draft).patch).toEqual({
      auto_enabled: true,
      min_session_minutes: 15,
    })
  })

  it('sends a glob list, and null for an empty box (no globs)', () => {
    const draft = toDraft(config)
    draft.include = '*.sav\nprofile/**'
    expect(buildPatch(config, draft).patch).toEqual({ include_globs: ['*.sav', 'profile/**'] })

    const stored = backupConfig({ exclude_globs: ['cache/**'] })
    const cleared = toDraft(stored)
    cleared.exclude = '  \n'
    expect(buildPatch(stored, cleared).patch).toEqual({ exclude_globs: null })
  })

  it('sends null for an empty limit, and the number for a limit that is set', () => {
    const draft = toDraft(config)
    draft.auto.days = '' // The stored 30 days become no limit.
    draft.auto.last = '10'
    draft.manual.days = 14
    draft.manual.rule = 'and'
    expect(buildPatch(config, draft).patch).toEqual({
      auto_keep_days: null,
      auto_keep_last: 10,
      manual_keep_days: 14,
      manual_keep_rule: 'and',
    })
  })

  it('does not send a limit that is empty and was empty', () => {
    expect(buildPatch(config, toDraft(config)).patch).not.toHaveProperty('manual_keep_last')
  })

  it.each([
    [
      'min_session_minutes',
      (d: ReturnType<typeof toDraft>) => (d.minSessionMinutes = ''),
      '0 to 1440',
    ],
    [
      'min_session_minutes',
      (d: ReturnType<typeof toDraft>) => (d.minSessionMinutes = '1441'),
      '0 to 1440',
    ],
    [
      'min_session_minutes',
      (d: ReturnType<typeof toDraft>) => (d.minSessionMinutes = '-1'),
      '0 to 1440',
    ],
    [
      'min_session_minutes',
      (d: ReturnType<typeof toDraft>) => (d.minSessionMinutes = '1.5'),
      '0 to 1440',
    ],
    ['auto_keep_last', (d: ReturnType<typeof toDraft>) => (d.auto.last = '0'), '1 to 1000'],
    ['auto_keep_last', (d: ReturnType<typeof toDraft>) => (d.auto.last = '1001'), '1 to 1000'],
    ['auto_keep_days', (d: ReturnType<typeof toDraft>) => (d.auto.days = '3651'), '1 to 3650'],
    ['manual_keep_last', (d: ReturnType<typeof toDraft>) => (d.manual.last = 'x'), '1 to 1000'],
    ['manual_keep_days', (d: ReturnType<typeof toDraft>) => (d.manual.days = '0'), '1 to 3650'],
  ])('names the field %s when its value is wrong (%#)', (field, edit, range) => {
    const draft = toDraft(config)
    edit(draft)
    const { problems } = buildPatch(config, draft)
    expect(Object.keys(problems)).toEqual([field])
    expect(problems[field as keyof typeof problems]).toContain(range)
  })

  it('accepts the bounds', () => {
    const draft = toDraft(config)
    draft.minSessionMinutes = 0
    draft.auto.last = 1000
    draft.auto.days = 3650
    draft.manual.last = 1
    draft.manual.days = 1
    const { patch, problems } = buildPatch(config, draft)
    expect(problems).toEqual({})
    expect(patch).toEqual({
      min_session_minutes: 0,
      auto_keep_last: 1000,
      auto_keep_days: 3650,
      manual_keep_last: 1,
      manual_keep_days: 1,
    })
  })
})

describe('mergeDraft', () => {
  const before = toDraft(backupConfig())

  it('takes the stored value for a field that the user did not touch', () => {
    const after = toDraft(backupConfig({ min_session_minutes: 90, auto_keep_rule: 'and' }))
    const merged = mergeDraft(structuredClone(before), before, after)
    expect(merged.minSessionMinutes).toBe(90)
    expect(merged.auto.rule).toBe('and')
  })

  it('keeps the edit of a field that the user touched', () => {
    const current = structuredClone(before)
    current.include = '*.sav'
    current.manual.days = '14'
    const after = toDraft(
      backupConfig({ include_globs: ['other'], manual_keep_days: 30, min_session_minutes: 90 }),
    )
    const merged = mergeDraft(current, before, after)
    expect(merged.include).toBe('*.sav')
    expect(merged.manual.days).toBe('14')
    expect(merged.minSessionMinutes).toBe(90)
  })

  it('counts a change of blanks only as no edit', () => {
    const current = structuredClone(before)
    current.include = '\n'
    current.minSessionMinutes = ' 60 '
    const after = toDraft(backupConfig({ include_globs: ['a'], min_session_minutes: 5 }))
    const merged = mergeDraft(current, before, after)
    expect(merged.include).toBe('a')
    expect(merged.minSessionMinutes).toBe(5)
  })
})
