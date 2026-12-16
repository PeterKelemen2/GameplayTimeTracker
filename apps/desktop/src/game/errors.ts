import type { IpcError } from '../ipc'
import type { SessionSource } from '../bindings'

const MISSING: Record<string, string> = {
  'game.not_found': 'This game no longer exists. It may have been deleted.',
  'matcher.not_found': 'This process matcher no longer exists. It may have been deleted.',
  'launch_config.not_found': 'This launch config no longer exists. It may have been deleted.',
  'session.not_found': 'This session no longer exists. It may have been deleted already.',
  'session.running': 'This session is still running. You can delete it after it ends.',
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

/** What the user can do about a SteamGridDB failure. The client's own text is plain, but it has no advice. */
const SGDB_MESSAGES: Record<string, string> = {
  'sgdb.no_key': 'Save your SteamGridDB API key in Settings first.',
  'sgdb.unauthorized': 'SteamGridDB did not accept the API key. Check it in Settings.',
  'sgdb.not_found': 'SteamGridDB has no images for this game.',
  'sgdb.rate_limited': 'SteamGridDB asks you to slow down. Try again in a minute.',
  'sgdb.timeout': 'SteamGridDB did not answer in time. Try again later.',
  'sgdb.network': 'GTT could not connect to SteamGridDB. Check your connection and try again.',
  'sgdb.server_error': 'SteamGridDB has a problem right now. Try again later.',
  'sgdb.too_large': 'SteamGridDB sent an answer that GTT cannot use. Try again later.',
  'sgdb.bad_response': 'SteamGridDB sent an answer that GTT cannot use. Try again later.',
  'sgdb.disallowed_host': 'SteamGridDB sent an answer that GTT cannot use. Try again later.',
  'sgdb.disallowed_scheme': 'SteamGridDB sent an answer that GTT cannot use. Try again later.',
}

/** Codes whose core message is written for the user: it names the reason, and never a key, a URL or a path. */
const OWN_ASSET_MESSAGES = new Set([
  'assets.no_image',
  'assets.invalid_image',
  'assets.unsupported',
  'game.conflict',
  'sgdb.invalid_input',
])

/**
 * What to tell the user when an image change failed. SteamGridDB codes get advice. The message of the codes in
 * `OWN_ASSET_MESSAGES` is shown as it is (for example "The game has no icon to make a hero image from"). Anything
 * else gets `failure` and the message.
 */
export function describeAssetError(error: IpcError, failure: string): string {
  const advice = SGDB_MESSAGES[error.code]
  if (advice !== undefined) return advice
  if (OWN_ASSET_MESSAGES.has(error.code)) return error.message
  return describeError(error, failure)
}

/** The session in the way of a manual session: the details of `session.overlap` (ADR 0025). */
export interface Overlap {
  /** Epoch milliseconds. */
  startedAt: number
  /** Epoch milliseconds, or `null` for a session that is still running or not written yet. */
  endedAt: number | null
  source: SessionSource | null
}

const SOURCES: readonly string[] = ['tracked', 'manual', 'imported']

/**
 * The details of a `session.overlap` error, or `null` if the error is another one or its details are not what the
 * core sends. The details are checked here, so a wrong shape gives the core's own message and never a broken text.
 */
export function overlapOf(error: IpcError): Overlap | null {
  if (error.code !== 'session.overlap') return null
  const details = error.details
  if (typeof details !== 'object' || details === null || Array.isArray(details)) return null
  const { started_at: startedAt, ended_at: endedAt, source } = details
  if (typeof startedAt !== 'number' || !Number.isFinite(startedAt)) return null
  if (endedAt !== null && endedAt !== undefined) {
    if (typeof endedAt !== 'number' || !Number.isFinite(endedAt)) return null
  }
  return {
    startedAt,
    endedAt: typeof endedAt === 'number' ? endedAt : null,
    source:
      typeof source === 'string' && SOURCES.includes(source) ? (source as SessionSource) : null,
  }
}
