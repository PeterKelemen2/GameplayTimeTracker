// The settings form of a game's save backups, as plain functions (ADR 0028 § The config, ADR 0029). The form holds
// text, because that is what inputs hold. `buildPatch` turns it into the patch of `backups_config_update`, and
// only for what changed. A field that the patch leaves out stays as it is in the core. For a field that may be
// empty, `null` sets it to no limit. The core checks every value again and decides.
import type { BackupConfig, BackupConfigPatch, KeepRule } from '../models'

/** The ranges of the core (`config.rs`). The page checks them first, so a message can name the field. */
export const MIN_SESSION_MINUTES_MAX = 1440
export const KEEP_LAST_MAX = 1000
export const KEEP_DAYS_MAX = 3650

/** What a number input gives: a number, or the text that it holds when it is not a number (an empty box is `''`). */
export type InputValue = string | number

export interface PolicyDraft {
  last: InputValue
  days: InputValue
  rule: KeepRule
}

export interface Draft {
  autoEnabled: boolean
  minSessionMinutes: InputValue
  /** One glob on each line. */
  include: string
  exclude: string
  auto: PolicyDraft
  manual: PolicyDraft
}

/** The fields of the form that a problem can be about. They are the names that the core uses in `validation.invalid`. */
export const FIELDS = [
  'min_session_minutes',
  'include_globs',
  'exclude_globs',
  'auto_keep_last',
  'auto_keep_days',
  'manual_keep_last',
  'manual_keep_days',
] as const
export type Field = (typeof FIELDS)[number]
export type Problems = Partial<Record<Field, string>>

export const isField = (name: string | null): name is Field =>
  name !== null && (FIELDS as readonly string[]).includes(name)

const limit = (value: number | null | undefined): InputValue => value ?? ''

/** What the form shows for a stored config. */
export function toDraft(config: BackupConfig): Draft {
  return {
    autoEnabled: config.auto_enabled,
    minSessionMinutes: config.min_session_minutes,
    include: (config.include_globs ?? []).join('\n'),
    exclude: (config.exclude_globs ?? []).join('\n'),
    auto: {
      last: limit(config.auto_keep_last),
      days: limit(config.auto_keep_days),
      rule: config.auto_keep_rule,
    },
    manual: {
      last: limit(config.manual_keep_last),
      days: limit(config.manual_keep_days),
      rule: config.manual_keep_rule,
    },
  }
}

/** The globs of a textarea: one on each line, with the blanks around each one and the empty lines dropped. */
export function parseGlobs(text: string): string[] {
  return text
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line !== '')
}

const text = (value: InputValue): string => String(value).trim()

/** The same form values, whatever the spacing: two drafts that mean the same thing are equal. */
export function sameDraft(a: Draft, b: Draft): boolean {
  const key = (d: Draft): string =>
    JSON.stringify([
      d.autoEnabled,
      text(d.minSessionMinutes),
      parseGlobs(d.include),
      parseGlobs(d.exclude),
      [text(d.auto.last), text(d.auto.days), d.auto.rule],
      [text(d.manual.last), text(d.manual.days), d.manual.rule],
    ])
  return key(a) === key(b)
}

/** A whole number from `min` to `max`, or `null` for an empty box, or `'bad'` for anything else. */
function whole(value: InputValue, min: number, max: number): number | null | 'bad' {
  const t = text(value)
  if (t === '') return null
  if (!/^\d+$/.test(t)) return 'bad'
  const n = Number(t)
  return n >= min && n <= max ? n : 'bad'
}

const sameValue = <T>(a: T, b: T): boolean => a === b
const sameText = (a: InputValue, b: InputValue): boolean => text(a) === text(b)
const sameGlobText = (a: string, b: string): boolean =>
  parseGlobs(a).join('\n') === parseGlobs(b).join('\n')
/** `next` for a field that the user did not touch (`now` is still `was`), else `now`. */
const pick = <T>(now: T, was: T, next: T, same: (a: T, b: T) => boolean): T =>
  same(now, was) ? next : now
const mergePolicy = (now: PolicyDraft, was: PolicyDraft, next: PolicyDraft): PolicyDraft => ({
  last: pick(now.last, was.last, next.last, sameText),
  days: pick(now.days, was.days, next.days, sameText),
  rule: pick(now.rule, was.rule, next.rule, sameValue),
})

/**
 * The form after the stored config changed from `before` to `after`: a field that the user has not touched (it still
 * holds `before`) follows the stored value, and a field that the user edited keeps the edit. A save then sends the
 * user's own changes, and never puts an old value of another field back.
 */
export function mergeDraft(current: Draft, before: Draft, after: Draft): Draft {
  return {
    autoEnabled: pick(current.autoEnabled, before.autoEnabled, after.autoEnabled, sameValue),
    minSessionMinutes: pick(
      current.minSessionMinutes,
      before.minSessionMinutes,
      after.minSessionMinutes,
      sameText,
    ),
    include: pick(current.include, before.include, after.include, sameGlobText),
    exclude: pick(current.exclude, before.exclude, after.exclude, sameGlobText),
    auto: mergePolicy(current.auto, before.auto, after.auto),
    manual: mergePolicy(current.manual, before.manual, after.manual),
  }
}

const sameGlobs = (draft: string[], stored: string[] | null): boolean => {
  const list = stored ?? []
  return draft.length === list.length && draft.every((glob, i) => glob === list[i])
}

/**
 * The patch for what the user changed, and what is wrong with the form. The patch is only fit to send when there
 * is no problem.
 */
export function buildPatch(
  config: BackupConfig,
  draft: Draft,
): { patch: BackupConfigPatch; problems: Problems } {
  const patch: BackupConfigPatch = {}
  const problems: Problems = {}

  if (draft.autoEnabled !== config.auto_enabled) patch.auto_enabled = draft.autoEnabled

  const minutes = whole(draft.minSessionMinutes, 0, MIN_SESSION_MINUTES_MAX)
  if (minutes === null || minutes === 'bad') {
    problems.min_session_minutes = `Enter a whole number of minutes from 0 to ${MIN_SESSION_MINUTES_MAX}.`
  } else if (minutes !== config.min_session_minutes) {
    patch.min_session_minutes = minutes
  }

  const include = parseGlobs(draft.include)
  if (!sameGlobs(include, config.include_globs)) {
    patch.include_globs = include.length === 0 ? null : include
  }
  const exclude = parseGlobs(draft.exclude)
  if (!sameGlobs(exclude, config.exclude_globs)) {
    patch.exclude_globs = exclude.length === 0 ? null : exclude
  }

  const numbers = [
    ['auto_keep_last', draft.auto.last, config.auto_keep_last, KEEP_LAST_MAX, 'snapshots'],
    ['auto_keep_days', draft.auto.days, config.auto_keep_days, KEEP_DAYS_MAX, 'days'],
    ['manual_keep_last', draft.manual.last, config.manual_keep_last, KEEP_LAST_MAX, 'snapshots'],
    ['manual_keep_days', draft.manual.days, config.manual_keep_days, KEEP_DAYS_MAX, 'days'],
  ] as const
  for (const [field, value, stored, max, unit] of numbers) {
    const n = whole(value, 1, max)
    if (n === 'bad') {
      problems[field] =
        `Enter a whole number of ${unit} from 1 to ${max}, or leave it empty for no limit.`
    } else if (n !== stored) {
      patch[field] = n
    }
  }

  if (draft.auto.rule !== config.auto_keep_rule) patch.auto_keep_rule = draft.auto.rule
  if (draft.manual.rule !== config.manual_keep_rule) patch.manual_keep_rule = draft.manual.rule
  return { patch, problems }
}
