// Checks that mirror the server's, so a mistake shows at once. The server stays the authority and checks again
// (ADR 0037): at least 12 characters (Unicode scalar values) and at most 1024 bytes, no other rules.
import type { FieldError } from './api/bindings'
import { fieldMessage } from './messages'

export const PASSWORD_MIN_CHARS = 12
export const PASSWORD_MAX_BYTES = 1024

export function passwordProblem(password: string): FieldError | null {
  if ([...password].length < PASSWORD_MIN_CHARS) return 'validation.password_too_short'
  if (new TextEncoder().encode(password).length > PASSWORD_MAX_BYTES) {
    return 'validation.password_too_long'
  }
  return null
}

/** The messages for a new password and its confirmation, by field name. An empty object means no problem. */
export function newPasswordErrors(
  fields: { password: string; confirm: string },
  names: { password: string; confirm: string } = { password: 'password', confirm: 'confirm' },
): Record<string, string> {
  const errors: Record<string, string> = {}
  const problem = passwordProblem(fields.password)
  if (problem) errors[names.password] = fieldMessage(names.password, problem)
  else if (fields.password !== fields.confirm) {
    errors[names.confirm] = 'The two passwords do not match.'
  }
  return errors
}
