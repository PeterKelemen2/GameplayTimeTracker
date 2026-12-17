import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import { commands, emit, fail, listenerCount, ok, resetCore } from '../test/core'
import { deferred } from '../test/deferred'
import { alerts, button } from '../test/dom'

vi.mock('../bindings', () => import('../test/core'))

let app: Awaited<ReturnType<typeof mountApp>>

beforeEach(() => {
  resetCore()
  commands.settingsSet.mockResolvedValue(ok(null))
})
afterEach(() => {
  app?.wrapper.unmount()
  resetStores()
})

async function open(values: Record<string, boolean> = {}): Promise<void> {
  commands.settingsGetAll.mockResolvedValue(ok(values))
  app = await mountApp('/settings')
  await flushPromises()
}

const section = (): Element => {
  const found = document.querySelector('[aria-labelledby="settings-updates"]')
  if (!found) throw new Error('no Updates section')
  return found
}

const statuses = (): string[] =>
  [...section().querySelectorAll('[role="status"]')].map((s) =>
    (s.textContent ?? '').replace(/\s+/g, ' ').trim(),
  )

function toggle(): HTMLInputElement {
  const label = [...section().querySelectorAll('label')].find((l) =>
    l.textContent?.includes('Check for updates when GTT starts'),
  )
  const input = label?.querySelector('input')
  if (!input) throw new Error('no toggle')
  return input
}

it('is the last section, and says that the check contacts GitHub', async () => {
  await open()
  const headings = [...document.querySelectorAll('h2')].map((h) => h.textContent)
  expect(headings.at(-1)).toBe('Updates')
  expect(section().textContent).toContain('GitHub')
})

it('shows and stores updates.check_on_start through the core', async () => {
  await open({ 'updates.check_on_start': true })
  expect(toggle().checked).toBe(true)
  toggle().checked = false
  toggle().dispatchEvent(new Event('change'))
  await flushPromises()
  expect(commands.settingsSet).toHaveBeenCalledTimes(1)
  expect(commands.settingsSet).toHaveBeenCalledWith('updates.check_on_start', false)
})

it('says that the app is up to date', async () => {
  commands.updatesCheck.mockResolvedValue(ok('up_to_date'))
  await open()
  await button('Check for updates').trigger('click')
  await flushPromises()
  expect(commands.updatesCheck).toHaveBeenCalledTimes(1)
  expect(commands.updatesCheck).toHaveBeenCalledWith()
  expect(statuses()).toEqual(['You have the newest version.'])
  expect(alerts()).toEqual([])
})

it('shows nothing when the user declines', async () => {
  commands.updatesCheck.mockResolvedValue(ok('up_to_date'))
  await open()
  await button('Check for updates').trigger('click')
  await flushPromises()
  commands.updatesCheck.mockResolvedValue(ok('declined'))
  await button('Check for updates').trigger('click')
  await flushPromises()
  expect(statuses()).toEqual([])
  expect(alerts()).toEqual([])
})

it('shows the error of a failed check', async () => {
  commands.updatesCheck.mockResolvedValue(
    fail('updates.check_failed', 'GTT could not check for updates.'),
  )
  await open()
  await button('Check for updates').trigger('click')
  await flushPromises()
  expect(alerts()).toEqual(['GTT could not check for updates.'])
  expect(statuses()).toEqual([])
})

it('shows a bad signature as the core says it', async () => {
  commands.updatesCheck.mockResolvedValue(
    fail('updates.bad_signature', 'The downloaded update is not signed.'),
  )
  await open()
  await button('Check for updates').trigger('click')
  await flushPromises()
  expect(alerts()).toEqual(['The downloaded update is not signed.'])
})

it('says when the releases page opened', async () => {
  commands.updatesCheck.mockResolvedValue(ok('opened_releases_page'))
  await open()
  await button('Check for updates').trigger('click')
  await flushPromises()
  expect(statuses()).toEqual(['The releases page opened in your web browser.'])
})

it('shows the download from update-status, then the install', async () => {
  const pending = deferred<unknown>()
  commands.updatesCheck.mockReturnValue(pending.promise)
  await open()
  expect(listenerCount('update-status')).toBe(1)
  await button('Check for updates').trigger('click')
  expect(button('Check for updates').attributes('disabled')).toBeDefined()

  emit('update-status', { state: 'downloading', done_bytes: 250, total_bytes: 1000 })
  await flushPromises()
  expect(statuses()).toEqual(['Downloading the update: 25%'])
  const progress = section().querySelector('progress')
  expect(progress?.getAttribute('value')).toBe('250')
  expect(progress?.getAttribute('max')).toBe('1000')

  // No size from the server: no percent.
  emit('update-status', { state: 'downloading', done_bytes: 500, total_bytes: null })
  await flushPromises()
  expect(statuses()).toEqual(['Downloading the update'])

  emit('update-status', { state: 'installing', done_bytes: 1000, total_bytes: 1000 })
  pending.resolve(ok('installing'))
  await flushPromises()
  expect(statuses()).toEqual(['Installing the update. GTT closes and starts again.'])
})

it('stops listening when the page closes', async () => {
  await open()
  expect(listenerCount('update-status')).toBe(1)
  await app.router.push('library')
  await flushPromises()
  expect(listenerCount('update-status')).toBe(0)
})
