import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import { commands, fail, ok, resetCore } from '../test/core'
import { alerts, button, field, text } from '../test/dom'

vi.mock('../bindings', () => import('../test/core'))

const KEY = '0123456789abcdef0123456789abcdef'

let app: Awaited<ReturnType<typeof mountApp>>

async function open(): Promise<void> {
  app = await mountApp('/')
  await app.router.push('settings')
  await flushPromises()
}

function keyInput(): HTMLInputElement {
  return field('API key').element as HTMLInputElement
}

async function typeKey(value: string): Promise<void> {
  await field('API key').setValue(value)
}

beforeEach(() => {
  resetCore()
})
afterEach(() => {
  app.wrapper.unmount()
  resetStores()
})

it('shows that no key is saved, with a password field', async () => {
  await open()
  expect(commands.secretsSgdbKeyStatus).toHaveBeenCalled()
  expect(text()).toContain('No key is saved.')
  expect(keyInput().type).toBe('password')
  expect(keyInput().autocomplete).toBe('off')
  expect(button('Remove').attributes('disabled')).toBeDefined()
  expect(document.querySelectorAll('a[href*="steamgriddb"]')).toHaveLength(0)
})

it('saves the key once, clears the field and shows where it went', async () => {
  commands.secretsSgdbKeySet.mockResolvedValue(ok({ set: true, storage: 'keyring' }))
  await open()
  await typeKey(KEY)
  await button('Save').trigger('click')
  await flushPromises()

  expect(commands.secretsSgdbKeySet).toHaveBeenCalledTimes(1)
  expect(commands.secretsSgdbKeySet).toHaveBeenCalledWith(KEY)
  expect(keyInput().value).toBe('')
  expect(text()).toContain('A key is saved in the system keyring.')
  expect(document.body.innerHTML).not.toContain(KEY)
  expect(alerts()).toEqual([])
  expect(button('Remove').attributes('disabled')).toBeUndefined()
})

it('warns when the key is kept in a file', async () => {
  commands.secretsSgdbKeyStatus.mockResolvedValue(ok({ set: true, storage: 'file' }))
  await open()
  expect(text()).toContain('A key is saved in a file.')
  const warning = document.querySelector('.notice')
  expect(warning?.textContent).toMatch(/only file permissions protect/)
  expect(text()).not.toContain('system keyring')
})

it('shows a refused key inline and keeps the field for a fix', async () => {
  commands.secretsSgdbKeySet.mockResolvedValue(
    fail('validation.invalid', 'The API key can contain only the letters A to Z and digits', {
      field: 'key',
    }),
  )
  await open()
  await typeKey('not a key!')
  await button('Save').trigger('click')
  await flushPromises()

  expect(alerts()).toEqual(['The API key can contain only the letters A to Z and digits'])
  expect(keyInput().value).toBe('not a key!')
  expect(keyInput().getAttribute('aria-invalid')).toBe('true')
  expect(keyInput().getAttribute('aria-describedby')).toContain(
    document.querySelector('[role="alert"]')?.id,
  )
  expect(text()).toContain('No key is saved.')
})

it('shows a keyring that refuses as an alert', async () => {
  commands.secretsSgdbKeySet.mockResolvedValue(
    fail('secrets.store_failed', 'The system keyring refused the request. Unlock it and try again'),
  )
  await open()
  await typeKey(KEY)
  await button('Save').trigger('click')
  await flushPromises()
  expect(alerts()).toEqual(['The system keyring refused the request. Unlock it and try again'])
  expect(keyInput().getAttribute('aria-invalid')).toBe('false')
})

it('removes the key', async () => {
  commands.secretsSgdbKeyStatus.mockResolvedValue(ok({ set: true, storage: 'keyring' }))
  commands.secretsSgdbKeyClear.mockResolvedValue(ok(null))
  await open()
  await button('Remove').trigger('click')
  await flushPromises()
  expect(commands.secretsSgdbKeyClear).toHaveBeenCalledTimes(1)
  expect(text()).toContain('No key is saved.')
  expect(button('Remove').attributes('disabled')).toBeDefined()
})

it('lets a key whose status cannot be read be removed', async () => {
  commands.secretsSgdbKeyStatus.mockResolvedValue(
    fail(
      'secrets.file_rejected',
      'The saved key was not read because other users could read or change the secrets file. Remove the key and save it again',
    ),
  )
  commands.secretsSgdbKeyClear.mockResolvedValue(ok(null))
  await open()
  expect(alerts()).toEqual([
    'The saved key was not read because other users could read or change the secrets file. Remove the key and save it again',
  ])
  await button('Remove').trigger('click')
  await flushPromises()
  expect(alerts()).toEqual([])
  expect(text()).toContain('No key is saved.')
})

it('shows a failed removal inline', async () => {
  commands.secretsSgdbKeyStatus.mockResolvedValue(ok({ set: true, storage: 'file' }))
  commands.secretsSgdbKeyClear.mockResolvedValue(fail('internal.io', 'File system error'))
  await open()
  await button('Remove').trigger('click')
  await flushPromises()
  expect(alerts()).toEqual(['The key could not be changed. File system error'])
  expect(text()).toContain('A key is saved in a file.')
})
