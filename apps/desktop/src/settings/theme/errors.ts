import type { IpcError } from '../../ipc'

/**
 * What to tell the user when a theme action failed. The code decides the text. Any other error gets `failure`
 * and the core's message, which for `validation.invalid` names the rule that the name or the file broke.
 */
export function describeThemeError(error: IpcError, failure: string): string {
  switch (error.code) {
    case 'theme.conflict':
      return 'A theme with this name exists already. Choose another name.'
    case 'theme.read_only':
      return 'Built-in themes cannot be changed. Duplicate it to make a copy that you can change.'
    case 'theme.not_found':
      return 'This theme no longer exists. It may have been deleted.'
    default:
      return `${failure} ${error.message}`
  }
}
