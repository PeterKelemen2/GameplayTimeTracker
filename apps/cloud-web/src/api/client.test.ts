import { describe, expect, it, vi } from 'vitest'
import { ApiError, createApiClient, isApiError } from './client'

function fakeFetch(response: Response | (() => Promise<Response>)) {
  return vi.fn<typeof fetch>(async () =>
    typeof response === 'function' ? response() : response.clone(),
  )
}

const jsonResponse = (body: unknown, init: ResponseInit = {}) =>
  new Response(JSON.stringify(body), {
    headers: { 'Content-Type': 'application/json' },
    ...init,
  })

const errorBody = (code: string, extra: Record<string, unknown> = {}) => ({
  code,
  message: `message of ${code}`,
  ...extra,
})

/** The headers and options of the one call that `fetch` got. */
function sent(fn: ReturnType<typeof fakeFetch>) {
  const [url, init] = fn.mock.calls[0]!
  return { url: String(url), init: init!, headers: init!.headers as Record<string, string> }
}

describe('requests', () => {
  type Client = ReturnType<typeof createApiClient>
  it.each<[string, (client: Client) => Promise<unknown>]>([
    ['POST', (c) => c.post('/api/v1/x', {})],
    ['PUT', (c) => c.put('/api/v1/x', {})],
    ['PATCH', (c) => c.patch('/api/v1/x', {})],
    ['DELETE', (c) => c.delete('/api/v1/x')],
  ])('sends the CSRF header and the cookie on a %s', async (method, call) => {
    const fetch = fakeFetch(new Response(null, { status: 204 }))
    await call(createApiClient({ fetch }))
    const { init, headers } = sent(fetch)
    expect(init.method).toBe(method)
    expect(headers['X-GTT-CSRF']).toBe('1')
    expect(init.credentials).toBe('same-origin')
  })

  it('sends no CSRF header on a GET, but still the cookie', async () => {
    const fetch = fakeFetch(jsonResponse({ ok: true }))
    await createApiClient({ fetch }).get('/api/v1/me')
    const { init, headers } = sent(fetch)
    expect(init.method).toBe('GET')
    expect(headers['X-GTT-CSRF']).toBeUndefined()
    expect(init.credentials).toBe('same-origin')
    expect(init.body).toBeUndefined()
  })

  it('sends a JSON body with its content type, and none for a call without a body', async () => {
    const fetch = fakeFetch(new Response(null, { status: 204 }))
    const client = createApiClient({ fetch })
    await client.post('/api/v1/auth/login', { email: 'a@b.c', password: 'secret' })
    await client.post('/api/v1/auth/logout')
    const [withBody, withoutBody] = fetch.mock.calls.map(([, init]) => init!)
    expect((withBody!.headers as Record<string, string>)['Content-Type']).toBe('application/json')
    expect(JSON.parse(withBody!.body as string)).toEqual({ email: 'a@b.c', password: 'secret' })
    expect(withoutBody!.body).toBeUndefined()
    expect((withoutBody!.headers as Record<string, string>)['Content-Type']).toBeUndefined()
  })

  it('returns the parsed JSON of a success, and undefined for a 204', async () => {
    const client = createApiClient({ fetch: fakeFetch(jsonResponse({ id: 1 })) })
    await expect(client.get('/api/v1/x')).resolves.toEqual({ id: 1 })
    const empty = createApiClient({ fetch: fakeFetch(new Response(null, { status: 204 })) })
    await expect(empty.post('/api/v1/x')).resolves.toBeUndefined()
  })

  it('looks up the global fetch when it is called, not when the client is made', async () => {
    const client = createApiClient()
    const later = fakeFetch(jsonResponse({ ok: 1 }))
    vi.stubGlobal('fetch', later)
    await expect(client.get('/api/v1/x')).resolves.toEqual({ ok: 1 })
    expect(later).toHaveBeenCalledOnce()
    vi.unstubAllGlobals()
  })
})

describe('errors', () => {
  it('parses { code, message, details } into an ApiError', async () => {
    const fetch = fakeFetch(
      jsonResponse(
        errorBody('validation.failed', {
          details: { password: 'validation.password_too_short', email: 'validation.email_invalid' },
        }),
        { status: 422 },
      ),
    )
    const error = await createApiClient({ fetch })
      .post('/api/v1/x', {})
      .catch((e: unknown) => e)
    expect(isApiError(error)).toBe(true)
    const apiError = error as ApiError
    expect(apiError.code).toBe('validation.failed')
    expect(apiError.status).toBe(422)
    expect(apiError.details).toEqual({
      password: 'validation.password_too_short',
      email: 'validation.email_invalid',
    })
    expect(apiError.retryAfter).toBeNull()
  })

  it('reads Retry-After as whole seconds', async () => {
    const fetch = fakeFetch(
      jsonResponse(errorBody('rate_limited'), { status: 429, headers: { 'Retry-After': '30' } }),
    )
    const error = (await createApiClient({ fetch })
      .post('/api/v1/auth/login', {})
      .catch((e: unknown) => e)) as ApiError
    expect(error.code).toBe('rate_limited')
    expect(error.retryAfter).toBe(30)
  })

  it('ignores a Retry-After that is a date', async () => {
    const fetch = fakeFetch(
      jsonResponse(errorBody('rate_limited'), {
        status: 429,
        headers: { 'Retry-After': 'Wed, 21 Oct 2026 07:28:00 GMT' },
      }),
    )
    const error = (await createApiClient({ fetch })
      .post('/api/v1/x', {})
      .catch((e: unknown) => e)) as ApiError
    expect(error.retryAfter).toBeNull()
  })

  it('turns an answer that is not the API shape into the code "unknown"', async () => {
    const fetch = fakeFetch(new Response('<html>Bad gateway</html>', { status: 502 }))
    const error = (await createApiClient({ fetch })
      .get('/api/v1/x')
      .catch((e: unknown) => e)) as ApiError
    expect(error.code).toBe('unknown')
    expect(error.status).toBe(502)
  })

  it('turns a failed fetch into the code "network"', async () => {
    const fetch = fakeFetch(() => Promise.reject(new TypeError('Failed to fetch')))
    const error = (await createApiClient({ fetch })
      .get('/api/v1/x')
      .catch((e: unknown) => e)) as ApiError
    expect(error.code).toBe('network')
    expect(error.status).toBe(0)
  })

  it('branches on the code: two errors with the same status differ by their code', async () => {
    const wrong = fakeFetch(jsonResponse(errorBody('auth.invalid_credentials'), { status: 401 }))
    const gone = fakeFetch(jsonResponse(errorBody('auth.unauthenticated'), { status: 401 }))
    const onUnauthenticated = vi.fn<() => void>()
    await createApiClient({ fetch: wrong, handlers: { onUnauthenticated } })
      .post('/api/v1/auth/login', {})
      .catch(() => {})
    expect(onUnauthenticated).not.toHaveBeenCalled()
    await createApiClient({ fetch: gone, handlers: { onUnauthenticated } })
      .get('/api/v1/me/sessions')
      .catch(() => {})
    expect(onUnauthenticated).toHaveBeenCalledOnce()
  })
})

describe('the auth handlers', () => {
  it('calls onUnauthenticated for auth.unauthenticated, and still throws', async () => {
    const onUnauthenticated = vi.fn<() => void>()
    const fetch = fakeFetch(jsonResponse(errorBody('auth.unauthenticated'), { status: 401 }))
    const client = createApiClient({ fetch, handlers: { onUnauthenticated } })
    await expect(client.get('/api/v1/me/sessions')).rejects.toMatchObject({
      code: 'auth.unauthenticated',
    })
    expect(onUnauthenticated).toHaveBeenCalledOnce()
  })

  it('calls onPasswordChangeRequired for a 403 auth.password_change_required', async () => {
    const onPasswordChangeRequired = vi.fn<() => void>()
    const onUnauthenticated = vi.fn<() => void>()
    const fetch = fakeFetch(
      jsonResponse(errorBody('auth.password_change_required'), { status: 403 }),
    )
    const client = createApiClient({
      fetch,
      handlers: { onPasswordChangeRequired, onUnauthenticated },
    })
    await client.get('/api/v1/admin/users').catch(() => {})
    expect(onPasswordChangeRequired).toHaveBeenCalledOnce()
    expect(onUnauthenticated).not.toHaveBeenCalled()
  })

  it('does not call a handler for another 403, such as auth.forbidden', async () => {
    const handlers = {
      onUnauthenticated: vi.fn<() => void>(),
      onPasswordChangeRequired: vi.fn<() => void>(),
    }
    const fetch = fakeFetch(jsonResponse(errorBody('auth.forbidden'), { status: 403 }))
    await createApiClient({ fetch, handlers })
      .get('/api/v1/admin/users')
      .catch(() => {})
    expect(handlers.onUnauthenticated).not.toHaveBeenCalled()
    expect(handlers.onPasswordChangeRequired).not.toHaveBeenCalled()
  })

  it('leaves the handlers out when the caller asks for it (handleAuth: false)', async () => {
    const onUnauthenticated = vi.fn<() => void>()
    const fetch = fakeFetch(jsonResponse(errorBody('auth.unauthenticated'), { status: 401 }))
    const client = createApiClient({ fetch, handlers: { onUnauthenticated } })
    await client.get('/api/v1/me', { handleAuth: false }).catch(() => {})
    expect(onUnauthenticated).not.toHaveBeenCalled()
  })

  it('uses the handlers that setHandlers sets', async () => {
    const onUnauthenticated = vi.fn<() => void>()
    const fetch = fakeFetch(jsonResponse(errorBody('auth.unauthenticated'), { status: 401 }))
    const client = createApiClient({ fetch })
    client.setHandlers({ onUnauthenticated })
    await client.get('/api/v1/x').catch(() => {})
    expect(onUnauthenticated).toHaveBeenCalledOnce()
  })
})
