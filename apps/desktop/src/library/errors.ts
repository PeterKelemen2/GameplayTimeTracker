import type { IpcError } from '../ipc'

/**
 * What to tell the user when adding a game failed. The code decides the text. The core's message is shown only
 * for `validation.invalid`, where it says which rule the file broke, and as extra detail for unknown errors.
 * `nameOf` finds the name of a game by its ID, for `game.conflict`.
 */
export function addGameMessage(
  error: IpcError,
  nameOf: (id: string) => string | undefined,
): string {
  switch (error.code) {
    case 'validation.invalid':
      return `This file cannot be added. ${error.message}`
    case 'game.conflict': {
      const id = error.detail('id')
      const name = id === null ? undefined : nameOf(id)
      return name === undefined
        ? 'A game in your library already starts this program.'
        : `“${name}” in your library already starts this program.`
    }
    default:
      return `The game could not be added. ${error.message}`
  }
}
