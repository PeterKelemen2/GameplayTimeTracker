// The words of the save backup UI for the codes of the core (ADR 0028). The core sends codes, and the page owns the
// text, as `transfer/words.ts` does for the imports.
import type { SnapshotSkipReason, SnapshotTrigger } from '../models'

const TRIGGERS: Record<SnapshotTrigger, string> = {
  auto: 'Automatic',
  manual: 'Manual',
  pre_restore: 'Before restore',
}

/** The word for what made a snapshot. A trigger that this build does not know shows as it is. */
export const triggerWord = (trigger: string): string =>
  (TRIGGERS as Record<string, string>)[trigger] ?? trigger

const SKIP_REASONS: Record<SnapshotSkipReason, string> = {
  link: 'a link, which is never followed',
  special: 'not a normal file',
  invalid_path: 'its name cannot be stored on Windows',
  case_clash: 'another file has the same name in other letter case',
  unreadable: 'it could not be read',
}

/** Why the walk skipped a file, as a short phrase. A reason that this build does not know shows as it is. */
export const skipReasonWord = (reason: string): string =>
  (SKIP_REASONS as Record<string, string>)[reason] ?? reason

/** `1 file` or `3 files`. */
export const countWord = (count: number, noun: string): string =>
  `${count} ${noun}${count === 1 ? '' : 's'}`
