import type { IpcError } from '../ipc'

const MISSING: Record<string, string> = {
  'game.not_found': 'This game no longer exists. It may have been deleted.',
  'matcher.not_found': 'This process matcher no longer exists. It may have been deleted.',
  'launch_config.not_found': 'This launch config no longer exists. It may have been deleted.',
}

/**
 * What to tell the user when a change on the game page failed. The code decides the text. The core's message is
 * shown for `validation.invalid`, where it names the rule that the input broke, and after `failure` for errors
 * that the UI has no text for.
 */
export function describeError(error: IpcError, failure: string): string {
  if (error.code === 'validation.invalid') return error.message
  if (error.code === 'matcher.conflict') {
    return 'This game already has a process matcher with this kind and value.'
  }
  return MISSING[error.code] ?? `${failure} ${error.message}`
}

/** The form field that a `validation.invalid` error is about (`details.field`), or `null`. */
export function invalidField(error: IpcError | null): string | null {
  return error?.code === 'validation.invalid' ? error.detail('field') : null
}
