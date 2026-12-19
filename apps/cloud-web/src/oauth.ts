// The authorize request of the consent page (ADR 0043, ADR 0048). The page reads the query of
// `/oauth/authorize?…` once, checks its shape (the server checks every field again), and keeps it in
// `sessionStorage` while the visitor logs in. The stored text is only ever parsed with `URLSearchParams`, and only the
// seven known keys and the time it was saved are read from it: it never becomes a URL or a path. The router navigates
// by route name only. A stored request expires after `PENDING_MAX_AGE_MS`, the lifetime of the desktop's loopback
// listener, and a logout drops it: a later login on the same tab never finds an old request.
import type { FieldError } from './api/bindings'

/** The `sessionStorage` key of the request that waits for a login (ADR 0043). */
export const PENDING_KEY = 'gtt.oauth.pending'
/** The stored key that holds the time the request was saved, in milliseconds since the epoch. */
const SAVED_AT_KEY = 'saved_at'
/** How long a stored request is kept: 10 minutes, as long as the desktop's loopback listener waits. */
export const PENDING_MAX_AGE_MS = 10 * 60 * 1000

export const CLIENT_ID = 'gtt-desktop'
export const CODE_CHALLENGE_METHOD = 'S256'
export const DEVICE_NAME_MAX_CHARS = 64

/** The keys of the query, in the order they are stored. */
const KEYS = [
  'response_type',
  'client_id',
  'redirect_uri',
  'code_challenge',
  'code_challenge_method',
  'state',
  'device_name',
] as const

type Key = (typeof KEYS)[number]
export type AuthorizeQuery = Readonly<Record<Key, string>>

const BASE64URL = /^[A-Za-z0-9_-]+$/
/** `http://127.0.0.1:<port>/cb` or `http://[::1]:<port>/cb`; port 1 to 65535, decimal, no leading zero. */
const REDIRECT_URI = /^http:\/\/(?:127\.0\.0\.1|\[::1\]):([1-9][0-9]{0,4})\/cb$/

/** The port of a valid `redirect_uri`, or `null`. */
export function redirectPort(uri: string): number | null {
  const found = REDIRECT_URI.exec(uri)
  if (!found) return null
  const port = Number(found[1])
  return port <= 65_535 ? port : null
}

/**
 * Reads an authorize query. Answers `null` when any of the seven keys is missing, repeated or malformed. Other keys
 * are ignored. `device_name` must be there, but its rules are checked only when the user approves: the user can
 * edit it on the page.
 */
export function parseAuthorizeQuery(search: string): AuthorizeQuery | null {
  let params: URLSearchParams
  try {
    params = new URLSearchParams(search)
  } catch {
    return null
  }
  const query: Partial<Record<Key, string>> = {}
  for (const key of KEYS) {
    const values = params.getAll(key)
    if (values.length !== 1) return null
    query[key] = values[0] as string
  }
  const q = query as AuthorizeQuery
  const valid =
    q.response_type === 'code' &&
    q.client_id === CLIENT_ID &&
    redirectPort(q.redirect_uri) !== null &&
    q.code_challenge_method === CODE_CHALLENGE_METHOD &&
    q.code_challenge.length === 43 &&
    BASE64URL.test(q.code_challenge) &&
    q.state.length >= 16 &&
    q.state.length <= 128 &&
    BASE64URL.test(q.state) &&
    // A sane upper bound before the user sees it; the exact rules come at approval.
    q.device_name.length <= 1024
  return valid ? q : null
}

/** The query text with exactly the seven keys, for `sessionStorage`. */
export const serializeAuthorizeQuery = (query: AuthorizeQuery): string =>
  new URLSearchParams(KEYS.map((key) => [key, query[key]])).toString()

/** The stored text: the seven keys, then the time it was saved. */
const serializePending = (query: AuthorizeQuery, savedAt: number): string =>
  `${serializeAuthorizeQuery(query)}&${SAVED_AT_KEY}=${savedAt}`

/** `true` when the stored text has exactly one save time, and it is no older than `PENDING_MAX_AGE_MS`. */
function isFresh(stored: string, now: number): boolean {
  let values: string[]
  try {
    values = new URLSearchParams(stored).getAll(SAVED_AT_KEY)
  } catch {
    return false
  }
  if (values.length !== 1 || !/^[0-9]{1,16}$/.test(values[0] as string)) return false
  const age = now - Number(values[0])
  // A time in the future (a clock that moved back) counts as not fresh too.
  return age >= 0 && age <= PENDING_MAX_AGE_MS
}

/** Characters that a name cannot have: control characters, and format characters but the zero-width joiner. */
const FORBIDDEN = /\p{Cc}|(?!\u200d)\p{Cf}/u

/** The device name as the server stores it (trimmed, NFC), or the field code of its problem. */
export function checkDeviceName(name: string): { name: string } | { problem: FieldError } {
  const normalized = name.trim().normalize('NFC')
  if (normalized === '') return { problem: 'validation.required' }
  if ([...normalized].length > DEVICE_NAME_MAX_CHARS) {
    return { problem: 'validation.display_name_too_long' }
  }
  if (FORBIDDEN.test(normalized)) return { problem: 'validation.display_name_invalid' }
  return { name: normalized }
}

/** `true` when the server's `redirect_to` goes to exactly the `redirect_uri` that the page sent, with a query. */
export const isExpectedRedirect = (redirectTo: string, redirectUri: string): boolean =>
  redirectTo.startsWith(`${redirectUri}?`)

function storage(): Storage | null {
  try {
    return window.sessionStorage
  } catch {
    return null // Storage blocked by the browser.
  }
}

/**
 * The stored text, or `null` when there is none. An expired request (or one without a valid save time) is removed
 * and is `null`.
 */
function readStored(): string | null {
  const stored = storage()?.getItem(PENDING_KEY) ?? null
  if (stored === null) return null
  if (!isFresh(stored, Date.now())) {
    clearPending()
    return null
  }
  return stored
}

/** The stored request, read again with the same checks; `null` when there is none, it expired, or it is not valid. */
export function readPending(): AuthorizeQuery | null {
  const stored = readStored()
  return stored === null ? null : parseAuthorizeQuery(stored)
}

export const hasPending = (): boolean => readPending() !== null

export function savePending(query: AuthorizeQuery): void {
  try {
    storage()?.setItem(PENDING_KEY, serializePending(query, Date.now()))
  } catch {
    // A full or blocked storage: the user opens the link from the desktop again after the login.
  }
}

/** Drops the stored request: after the decision, for a bad request, and at logout. */
export function clearPending(): void {
  try {
    storage()?.removeItem(PENDING_KEY)
  } catch {
    // A blocked storage holds nothing.
  }
}

/**
 * Takes the authorize request: from the address when it has a query (which is then removed from the address with
 * `history.replaceState`, so `state` and `code_challenge` stay out of the history), else from `sessionStorage`.
 * `found` is `false` when there was no request at all, or only an expired one.
 */
export function takeAuthorizeRequest(): { found: boolean; query: AuthorizeQuery | null } {
  const url = new URL(window.location.href)
  if (url.search !== '') {
    const query = parseAuthorizeQuery(url.search)
    // `history.state` stays as it is: the router keeps its position there.
    window.history.replaceState(window.history.state, '', url.pathname + url.hash)
    return { found: true, query }
  }
  const stored = readStored()
  if (stored === null) return { found: false, query: null }
  return { found: true, query: parseAuthorizeQuery(stored) }
}

/** Leaves the app for the loopback address. An object, so a test can replace `to` (jsdom's `location` cannot be). */
export const leave = {
  to(url: string): void {
    window.location.assign(url)
  },
}
