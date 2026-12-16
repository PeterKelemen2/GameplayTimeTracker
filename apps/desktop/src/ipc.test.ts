import { describe, expect, it } from 'vitest'
import { IpcError, toIpcError, unwrap, UNEXPECTED_CODE } from './ipc'

describe('unwrap', () => {
  it('gives the data of an ok result', async () => {
    await expect(unwrap(Promise.resolve({ status: 'ok' as const, data: [1, 2] }))).resolves.toEqual(
      [1, 2],
    )
  })

  it('throws an IpcError with the code, message and details of an error result', async () => {
    const pending = unwrap(
      Promise.resolve({
        status: 'error' as const,
        error: { code: 'game.conflict', message: 'Taken', details: { id: 'g9' } },
      }),
    )
    const error = await pending.catch((e: unknown) => e)
    expect(error).toBeInstanceOf(IpcError)
    expect(error).toMatchObject({ code: 'game.conflict', message: 'Taken', details: { id: 'g9' } })
  })

  it('sets details to null when the core sends none', async () => {
    const error = await unwrap(
      Promise.resolve({ status: 'error' as const, error: { code: 'x.y', message: 'm' } }),
    ).catch((e: unknown) => e)
    expect((error as IpcError).details).toBeNull()
  })

  it('lets a failure of the bridge itself through', async () => {
    await expect(unwrap(Promise.reject(new TypeError('no bridge')))).rejects.toThrow('no bridge')
  })
})

describe('IpcError.detail', () => {
  it('reads a string from the details', () => {
    const error = new IpcError({ code: 'a.b', message: 'm', details: { id: 'g1', n: 3 } })
    expect(error.detail('id')).toBe('g1')
    expect(error.detail('n')).toBeNull()
    expect(error.detail('missing')).toBeNull()
  })

  it('is null when the details are not an object', () => {
    expect(new IpcError({ code: 'a.b', message: 'm' }).detail('id')).toBeNull()
    expect(new IpcError({ code: 'a.b', message: 'm', details: ['id'] }).detail('id')).toBeNull()
    expect(new IpcError({ code: 'a.b', message: 'm', details: 'id' }).detail('id')).toBeNull()
  })
})

describe('toIpcError', () => {
  it('keeps an IpcError', () => {
    const error = new IpcError({ code: 'a.b', message: 'm' })
    expect(toIpcError(error)).toBe(error)
  })

  it('wraps any other failure under the unexpected code', () => {
    expect(toIpcError(new Error('boom'))).toMatchObject({ code: UNEXPECTED_CODE, message: 'boom' })
    expect(toIpcError('plugin said no')).toMatchObject({
      code: UNEXPECTED_CODE,
      message: 'plugin said no',
    })
  })
})
