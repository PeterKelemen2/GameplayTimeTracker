// What the UI says for each code of the API. The UI branches on `code` and never shows the server's `message`: these
// are plain sentences for people, and a code that this file does not know gets a generic one.
import type { ApiError } from './api/client'
import type { FieldError } from './api/bindings'

const FIELD_MESSAGES: Record<FieldError, string> = {
  'validation.required': 'This field is required.',
  'validation.email_invalid': 'Enter a valid email address, like name@example.com.',
  'validation.username_too_short': 'The username needs at least 3 characters.',
  'validation.username_too_long': 'The username can have at most 32 characters.',
  'validation.username_invalid':
    'Use only the letters A to Z (upper or lower case), the digits 0 to 9, "_", "-" and ".", with no punctuation at the start or the end.',
  'validation.display_name_too_long': 'The display name can have at most 64 characters.',
  'validation.display_name_invalid':
    'The display name cannot contain control characters or invisible formatting characters.',
  'validation.password_too_short': 'The password needs at least 12 characters.',
  'validation.password_too_long': 'The password is too long. It can have at most 1024 bytes.',
  'validation.current_password_wrong': 'This is not your current password.',
  'validation.password_unchanged': 'The new password must be different from the current one.',
  'validation.invalid_body': 'The server could not read the form. Reload the page and try again.',
  'validation.role_unknown': 'This role does not exist.',
  'validation.out_of_range': 'This value is out of range.',
  'validation.time_zone_unknown': 'The server does not know the time zone of this browser.',
}

/** A field that needs its own words for a code. */
const FIELD_OVERRIDES: Record<string, Partial<Record<FieldError, string>>> = {
  expires_in_hours: { 'validation.out_of_range': 'The lifetime must be 1 hour to 30 days.' },
  token: { 'validation.required': 'The link has no token. Open the whole link again.' },
  invite_token: {
    'validation.required': 'This page needs the invite link. Open the whole link again.',
  },
  temporary_password: {
    'validation.password_too_short': 'The temporary password needs at least 12 characters.',
  },
}

/** The sentence for one invalid field. A code from a newer server gets a generic sentence. */
export function fieldMessage(field: string, code: FieldError): string {
  return FIELD_OVERRIDES[field]?.[code] ?? FIELD_MESSAGES[code] ?? 'This value is not valid.'
}

/** The sentence for an error that belongs to the whole form or action. */
export function describeError(error: ApiError): string {
  switch (error.code) {
    case 'network':
      return 'Cannot reach the server. Check your connection and try again.'
    case 'not_found':
      return 'That item does not exist any more. Reload the page.'
    case 'auth.unauthenticated':
      return 'You are signed out. Sign in again.'
    case 'auth.invalid_credentials':
      return 'Wrong email or password.'
    case 'auth.password_change_required':
      return 'You must choose a new password first.'
    case 'auth.forbidden':
      return 'You are not allowed to do this.'
    case 'auth.busy':
      return 'The server is busy. Try again in a moment.'
    case 'rate_limited':
      return error.retryAfter === null
        ? 'Too many attempts. Try again later.'
        : `Too many attempts. Try again in ${error.retryAfter} s.`
    case 'csrf.rejected':
      return 'The server refused the request as a cross-site request. Reload the page. If this keeps happening, the server needs GTT_PUBLIC_URL set to the address you open.'
    case 'request.too_large':
      return 'The request was too large.'
    case 'request.timeout':
      return 'The request took too long. Check your connection and try again.'
    case 'validation.failed':
      return 'Some fields are not valid.'
    case 'setup.invalid_token':
      return 'The setup link is not valid, or it has expired. Restart the server to get a new link in its log.'
    case 'setup.already_done':
      return 'This server is already set up. Sign in instead.'
    case 'invite.invalid':
      return 'This invite link is not valid. It may be used, expired or revoked. Ask for a new one.'
    case 'registration.closed':
      return 'Registration is closed on this server. Ask an administrator for an account.'
    case 'users.email_taken':
      return 'This email is already in use.'
    case 'users.username_taken':
      return 'This username is already taken.'
    case 'users.last_admin':
      return 'This is the last active admin. Make another user an admin first, then try again.'
    case 'users.cannot_disable_self':
      return 'You cannot disable your own account.'
    case 'devices.revoked':
      return 'This device was revoked. It cannot be changed any more.'
    case 'internal':
      return 'The server had an error. Try again later.'
    case 'unknown':
      return `The server sent an answer that this page does not understand (status ${error.status}).`
    default:
      return 'Something went wrong. Try again.'
  }
}

/** Which field of a form an error of the whole action belongs to, if any. */
export const FIELD_OF_CODE: Partial<Record<ApiError['code'], string>> = {
  'users.email_taken': 'email',
  'users.username_taken': 'username',
}
