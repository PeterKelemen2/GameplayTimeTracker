// A fake `fetch` for the tests: a table from `"METHOD /path"` to an answer, and a record of every call.
import { vi } from 'vitest'
import type { ErrorCode, FieldError } from '../api/bindings'

export interface Call {
  method: string
  /** The URL as the client sent it, with its query string. */
  url: string
  headers: Record<string, string>
  /** The parsed JSON body, or `undefined` when there was none. */
  body: unknown
  credentials: RequestCredentials | undefined
}

export interface Reply {
  status?: number
  body?: unknown
  headers?: Record<string, string>
}

export type Answer = Reply | ((call: Call) => Reply)

export const json = (body: unknown, status = 200, headers: Record<string, string> = {}): Reply => ({
  status,
  body,
  headers,
})

export const noContent = (): Reply => ({ status: 204 })

/** An error in the API's shape: `{ code, message, details? }`. */
export function apiError(
  code: ErrorCode,
  status: number,
  extra: { details?: Record<string, FieldError>; headers?: Record<string, string> } = {},
): Reply {
  return {
    status,
    headers: extra.headers,
    body: { code, message: `server message for ${code}`, details: extra.details },
  }
}

function toResponse(reply: Reply): Response {
  const status = reply.status ?? 200
  const body = status === 204 || reply.body === undefined ? null : JSON.stringify(reply.body)
  return new Response(body, {
    status,
    headers: { 'Content-Type': 'application/json', ...reply.headers },
  })
}

/**
 * Replaces the global `fetch`. A call that no entry answers is recorded in `unhandled`, and gets a 404 in the API's
 * error shape, so a test can assert that the page made no call it did not expect.
 */
export function mockApi(table: Record<string, Answer>) {
  const calls: Call[] = []
  const unhandled: string[] = []
  const routes = new Map(Object.entries(table))
  const fetchMock = vi.fn<typeof fetch>(async (input, init) => {
    const url = String(input)
    const method = init?.method ?? 'GET'
    const headers = Object.fromEntries(
      Object.entries((init?.headers ?? {}) as Record<string, string>),
    )
    const raw = init?.body
    const call: Call = {
      method,
      url,
      headers,
      body: typeof raw === 'string' ? JSON.parse(raw) : undefined,
      credentials: init?.credentials,
    }
    calls.push(call)
    const answer = routes.get(`${method} ${url.split('?')[0]}`)
    if (answer === undefined) {
      unhandled.push(`${method} ${url}`)
      return toResponse(apiError('not_found', 404))
    }
    return toResponse(typeof answer === 'function' ? answer(call) : answer)
  })
  vi.stubGlobal('fetch', fetchMock)
  return {
    calls,
    unhandled,
    /** Changes or adds the answer of one route. */
    set(key: string, answer: Answer) {
      routes.set(key, answer)
    },
    /** The calls to one route. */
    to: (key: string): Call[] => calls.filter((c) => `${c.method} ${c.url.split('?')[0]}` === key),
  }
}
