// The one place that turns a command result into data or a typed error (desktop.md § IPC surface).
//
// Commands return `{ status: 'ok', data } | { status: 'error', error }`. `unwrap` gives the data, or
// throws an `IpcError`. The UI branches on `code` and never parses `message`, which is only for display.
import type { ErrorPayload, Value } from './bindings'

export type CommandResult<T> = { status: 'ok'; data: T } | { status: 'error'; error: ErrorPayload }

/** The code for a failure that did not come from the core, such as a broken IPC bridge. */
export const UNEXPECTED_CODE = 'ui.unexpected'

export class IpcError extends Error {
  readonly code: string
  readonly details: Value | null

  constructor(payload: { code: string; message: string; details?: Value | null }) {
    super(payload.message)
    this.name = 'IpcError'
    this.code = payload.code
    this.details = payload.details ?? null
  }

  /** A string from `details`, such as `id` or `field`, or `null`. Details are structured data, not text to parse. */
  detail(key: string): string | null {
    const details = this.details
    if (typeof details !== 'object' || details === null || Array.isArray(details)) return null
    const value = details[key]
    return typeof value === 'string' ? value : null
  }
}

/** Gives the data of an `ok` result and throws an `IpcError` for an `error` result. */
export async function unwrap<T>(pending: Promise<CommandResult<T>>): Promise<T> {
  const result = await pending
  if (result.status === 'ok') return result.data
  throw new IpcError(result.error)
}

/** Any thrown value as an `IpcError`, so a `catch` block can branch on `code` without type checks. */
export function toIpcError(thrown: unknown): IpcError {
  if (thrown instanceof IpcError) return thrown
  const message = thrown instanceof Error ? thrown.message : String(thrown)
  return new IpcError({ code: UNEXPECTED_CODE, message })
}
