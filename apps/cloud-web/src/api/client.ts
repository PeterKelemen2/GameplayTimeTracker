// The fetch wrapper for `/api/v1` (frontend.md § Cloud web UI, ADR 0038, ADR 0041).
//
// - Every request sends `credentials: 'same-origin'`; the browser adds the session cookie and the `Origin`.
// - Every request but GET sends `X-GTT-CSRF: 1`, which the server's CSRF check needs.
// - An error answer has the shape `{ code, message, details? }`. The client turns it into an `ApiError`, and the UI
//   branches on `code`, never on `message`.
// - `auth.unauthenticated` and `auth.password_change_required` call a handler, so the app can send the user to the
//   login or the change-password page from any request.
import type { ErrorBody, ErrorCode, FieldError } from './bindings'

/** The codes of the server, plus two that the client makes up: no answer at all, and an answer that is not ours. */
export type ApiErrorCode = ErrorCode | 'network' | 'unknown'

export class ApiError extends Error {
  readonly status: number
  readonly code: ApiErrorCode
  /** For `validation.failed`: the code of each invalid field. */
  readonly details: Readonly<Record<string, FieldError>> | null
  /** Seconds from the `Retry-After` header of a 429. */
  readonly retryAfter: number | null

  constructor(init: {
    status: number
    code: ApiErrorCode
    message: string
    details?: Readonly<Record<string, FieldError>> | null
    retryAfter?: number | null
  }) {
    super(init.message)
    this.name = 'ApiError'
    this.status = init.status
    this.code = init.code
    this.details = init.details ?? null
    this.retryAfter = init.retryAfter ?? null
  }
}

export const isApiError = (value: unknown): value is ApiError => value instanceof ApiError

export interface ApiHandlers {
  /** An answer with `auth.unauthenticated`: the session is gone. */
  onUnauthenticated: () => void
  /** An answer with `auth.password_change_required`: the user must choose a new password first. */
  onPasswordChangeRequired: () => void
}

export interface RequestOptions {
  signal?: AbortSignal
  /** `false` keeps the handlers out of it: the caller deals with the auth error itself. */
  handleAuth?: boolean
}

export interface ApiClient {
  get<T>(path: string, options?: RequestOptions): Promise<T>
  post<T = void>(path: string, body?: unknown, options?: RequestOptions): Promise<T>
  put<T = void>(path: string, body?: unknown, options?: RequestOptions): Promise<T>
  patch<T = void>(path: string, body?: unknown, options?: RequestOptions): Promise<T>
  delete<T = void>(path: string, options?: RequestOptions): Promise<T>
  /** Sets the handlers, or removes them with `{}`. */
  setHandlers(handlers: Partial<ApiHandlers>): void
}

export interface ApiClientOptions {
  /** The fetch to use. The default is the global one, looked up on each call. */
  fetch?: typeof fetch
  handlers?: Partial<ApiHandlers>
}

type Method = 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE'

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value)

function parseDetails(value: unknown): Record<string, FieldError> | null {
  if (!isRecord(value)) return null
  const details: Record<string, FieldError> = {}
  for (const [field, code] of Object.entries(value)) {
    if (typeof code === 'string') details[field] = code as FieldError
  }
  return details
}

/** `Retry-After` as whole seconds. The server sends seconds only; a date is ignored. */
function parseRetryAfter(value: string | null): number | null {
  if (value === null || !/^\d{1,9}$/.test(value.trim())) return null
  return Number(value.trim())
}

async function readError(response: Response): Promise<ApiError> {
  const retryAfter = parseRetryAfter(response.headers.get('Retry-After'))
  let body: unknown = null
  try {
    body = await response.json()
  } catch {
    // Not JSON: a proxy's error page, for example.
  }
  if (isRecord(body) && typeof body.code === 'string' && typeof body.message === 'string') {
    const { code, message, details } = body as unknown as ErrorBody
    return new ApiError({
      status: response.status,
      code,
      message,
      details: parseDetails(details),
      retryAfter,
    })
  }
  return new ApiError({
    status: response.status,
    code: 'unknown',
    message: `Unexpected answer: HTTP ${response.status}`,
    retryAfter,
  })
}

export function createApiClient(options: ApiClientOptions = {}): ApiClient {
  let handlers: Partial<ApiHandlers> = options.handlers ?? {}

  async function request<T>(
    method: Method,
    path: string,
    body: unknown,
    { signal, handleAuth = true }: RequestOptions = {},
  ): Promise<T> {
    const headers: Record<string, string> = { Accept: 'application/json' }
    if (method !== 'GET') headers['X-GTT-CSRF'] = '1'
    const init: RequestInit = { method, headers, credentials: 'same-origin', cache: 'no-store' }
    if (signal) init.signal = signal
    if (body !== undefined) {
      headers['Content-Type'] = 'application/json'
      init.body = JSON.stringify(body)
    }

    let response: Response
    try {
      response = await (options.fetch ?? ((...args) => globalThis.fetch(...args)))(path, init)
    } catch (cause) {
      if (signal?.aborted) throw cause
      throw new ApiError({ status: 0, code: 'network', message: 'The server did not answer' })
    }

    if (!response.ok) {
      const error = await readError(response)
      if (handleAuth) {
        if (error.code === 'auth.unauthenticated') handlers.onUnauthenticated?.()
        else if (error.code === 'auth.password_change_required') {
          handlers.onPasswordChangeRequired?.()
        }
      }
      throw error
    }
    if (response.status === 204) return undefined as T
    try {
      return (await response.json()) as T
    } catch {
      throw new ApiError({
        status: response.status,
        code: 'unknown',
        message: 'The answer is not JSON',
      })
    }
  }

  return {
    get: (path, opts) => request('GET', path, undefined, opts),
    post: (path, body, opts) => request('POST', path, body, opts),
    put: (path, body, opts) => request('PUT', path, body, opts),
    patch: (path, body, opts) => request('PATCH', path, body, opts),
    delete: (path, opts) => request('DELETE', path, undefined, opts),
    setHandlers(next) {
      handlers = next
    },
  }
}
