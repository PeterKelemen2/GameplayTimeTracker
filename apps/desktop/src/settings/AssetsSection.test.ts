import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import { commands, fail, ok, resetCore } from '../test/core'
import { alerts } from '../test/dom'

vi.mock('../bindings', () => import('../test/core'))

let app: Awaited<ReturnType<typeof mountApp>>

beforeEach(() => {
  resetCore()
  commands.settingsSet.mockResolvedValue(ok(null))
})
afterEach(() => {
  app.wrapper.unmount()
  resetStores()
})

async function open(values: Record<string, boolean> = {}): Promise<void> {
  commands.settingsGetAll.mockResolvedValue(ok(values))
  app = await mountApp('/settings')
}

function toggle(): HTMLInputElement {
  const label = [...document.querySelectorAll('label')].find((l) =>
    l.textContent?.includes('Prefer SteamGridDB images for new games'),
  )
  const input = label?.querySelector('input')
  if (!input) throw new Error('no toggle')
  return input
}

it('comes after the SteamGridDB key section, with its own heading', async () => {
  await open()
  const headings = [...document.querySelectorAll('h2')].map((h) => h.textContent)
  expect(headings.indexOf('Game images')).toBe(headings.indexOf('SteamGridDB') + 1)
  expect(document.querySelector('[aria-labelledby="settings-assets"]')?.textContent).toContain(
    'comes first',
  )
})

it('shows the stored value of assets.prefer_sgdb', async () => {
  await open({ 'assets.prefer_sgdb': true })
  expect(toggle().checked).toBe(true)
  app.wrapper.unmount()
  resetStores()
  await open({ 'assets.prefer_sgdb': false })
  expect(toggle().checked).toBe(false)
})

it('stores the toggle through the core, and nothing else', async () => {
  await open({ 'assets.prefer_sgdb': true })
  toggle().checked = false
  toggle().dispatchEvent(new Event('change'))
  await flushPromises()
  expect(commands.settingsSet).toHaveBeenCalledTimes(1)
  expect(commands.settingsSet).toHaveBeenCalledWith('assets.prefer_sgdb', false)
  expect(alerts()).toEqual([])
})

it('shows the core refusing the value', async () => {
  commands.settingsSet.mockResolvedValue(fail('settings.invalid_value', 'expected true or false'))
  await open({ 'assets.prefer_sgdb': true })
  toggle().checked = false
  toggle().dispatchEvent(new Event('change'))
  await flushPromises()
  expect(alerts()).toEqual(['expected true or false'])
})
